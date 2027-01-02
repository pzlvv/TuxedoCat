package pycharm.host.settings

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.nio.file.Files
import java.nio.file.NoSuchFileException
import java.nio.file.Path

/**
 * `mcp.json` 的 `computer-use` 条目增量维护（specs/072-computer-use/spec.md FR-014）。
 *
 * 宿主在读取 `mcp.json` 之前、解析到本机 Core 产物之后调用（仅 Windows 生效）：
 * 把 `computer-use` 条目增量写入用户配置目录的 `mcp.json`，`command[0]` 指向本机 Core
 * 可执行文件绝对路径，条目**默认未启用**（不改 `settings.json` 的 `mcp.enabled`，
 * 不写任何会话 `meta.json`）。
 *
 * 规则对照表（与 TS 宿主 / 安装器 / TUI 同一口径；写盘规则见
 * docs/architecture/core-ui-separation.md 第 4.6 节）：
 *
 * | 情形 | 结果 |
 * | --- | --- |
 * | 文件不存在 | 创建 `{"mcp":{"computer-use":{"type":"local","command":[...]}}}` |
 * | 服务器映射定位 | 优先 `mcp` 对象，其次 `mcpServers` 对象，否则根对象即映射 |
 * | 无同名条目 | 追加到映射末尾；既有键、条目与顺序原样保留 |
 * | 同名条目是产品托管形态 | 只刷新 `command[0]` 为当前 Core 可执行文件绝对路径 |
 * | 同名条目已被用户改写 | 原样保留，不覆盖 |
 * | 解析后 JSON 值与磁盘语义相同（含仅空白差异） | 不写盘 |
 * | 读不出 / 解析失败 / 锁超时 / 写入失败 | 拒绝写并保留原文件，只报告、不中断启动 |
 * | 非 Windows | 不写 `mcp.json` |
 *
 * 产品托管形态的判据（缺一不可）：`type == "local"`、无 `url` / `headers`、无自定义
 * `environment`、`command` 为长度 2 的字符串数组且 `command[1] == "mcp-computer-use"`。
 *
 * 写盘安全：跨进程锁（`FileLock.tryAcquire`，`mcp.json.lock`）+ 读不出拒绝写 +
 * 原子落盘（`FileLock.writeFileAtomic`：同目录临时文件 + rename，Windows 占用退避重试）+
 * 内容未变不落盘（比较解析后的 JSON 值）。
 */

/** 产品托管的 MCP 服务器名（`mcp.json` 服务器映射的 key） */
const val COMPUTER_USE_SERVER_NAME: String = "computer-use"

/** Core 隐藏动作：以 stdio 提供电脑操控 MCP 服务 */
const val COMPUTER_USE_SUBCOMMAND: String = "mcp-computer-use"

/** `computer-use` 条目增量维护结果 */
enum class McpEntrySyncOutcome { CREATED, UPDATED, UNCHANGED, SKIPPED_NON_WINDOWS }

/** 当前操作系统是否为 Windows（与 `FileLock` 的 os.name 判定同口径） */
fun isWindowsPlatform(): Boolean =
    System.getProperty("os.name").orEmpty().lowercase().startsWith("windows")

private fun hasNonEmptyString(value: JsonElement?): Boolean = when (value) {
    null, is JsonNull -> false
    is JsonPrimitive -> if (value.isString) value.content.trim().isNotEmpty() else true
    else -> true
}

private fun hasNonEmptyContainer(value: JsonElement?): Boolean = when (value) {
    null, is JsonNull -> false
    is JsonObject -> value.isNotEmpty()
    is JsonArray -> value.isNotEmpty()
    else -> true
}

/**
 * 同名条目是否为产品托管形态（specs/072-computer-use/spec.md FR-014）。
 *
 * 不符合（用户改写）时调用方必须原样保留该条目。
 */
fun isManagedComputerUseEntry(entry: JsonElement?): Boolean {
    val obj = entry as? JsonObject ?: return false
    val type = obj["type"] as? JsonPrimitive ?: return false
    if (!type.isString || type.content != "local") return false
    if (hasNonEmptyString(obj["url"]) || hasNonEmptyString(obj["endpoint"]) ||
        hasNonEmptyString(obj["serverUrl"])
    ) {
        return false
    }
    if (hasNonEmptyContainer(obj["headers"])) return false
    if (hasNonEmptyContainer(obj["environment"]) || hasNonEmptyContainer(obj["env"])) return false
    val command = obj["command"] as? JsonArray ?: return false
    if (command.size != 2) return false
    val first = command[0] as? JsonPrimitive ?: return false
    val second = command[1] as? JsonPrimitive ?: return false
    if (!first.isString || !second.isString) return false
    return second.content == COMPUTER_USE_SUBCOMMAND
}

private fun newComputerUseEntry(coreBinary: String): JsonObject = buildJsonObject {
    put("type", "local")
    put(
        "command",
        buildJsonArray {
            add(JsonPrimitive(coreBinary))
            add(JsonPrimitive(COMPUTER_USE_SUBCOMMAND))
        },
    )
}

/**
 * 合并规则（纯函数，不改入参）：把 `computer-use` 条目并入既有 `mcp.json` 根对象。
 *
 * - `existing == null`（文件不存在）：新建 `{"mcp":{"computer-use":...}}`（`mcp` 包裹形态）；
 * - 其余：按既有解析口径定位服务器映射（`McpParse.kt` 的 `parseMcpServerDefinitions`
 *   同序），保留全部既有键、服务器条目与顺序；缺席追加、托管形态只刷新 `command[0]`、
 *   用户改写原样保留。
 */
fun mergeComputerUseEntry(existing: JsonObject?, coreBinary: String): JsonObject {
    val entry = newComputerUseEntry(coreBinary)
    if (existing == null) {
        return buildJsonObject {
            put(
                "mcp",
                buildJsonObject {
                    put(COMPUTER_USE_SERVER_NAME, entry)
                },
            )
        }
    }
    val mcp = existing["mcp"] as? JsonObject
    val mcpServers = if (mcp == null) existing["mcpServers"] as? JsonObject else null
    val serverMap = mcp ?: mcpServers ?: existing
    val current = serverMap[COMPUTER_USE_SERVER_NAME]
    val nextMap: JsonObject = when {
        current == null -> JsonObject(serverMap + (COMPUTER_USE_SERVER_NAME to entry))
        isManagedComputerUseEntry(current) -> {
            val entryObj = current as JsonObject
            val command = entryObj["command"] as JsonArray
            val nextCommand = JsonArray(listOf(JsonPrimitive(coreBinary)) + command.drop(1))
            JsonObject(
                serverMap + (
                    COMPUTER_USE_SERVER_NAME to JsonObject(entryObj + ("command" to nextCommand))
                    ),
            )
        }
        // 用户改写：原样保留
        else -> serverMap
    }
    return when {
        mcp != null -> JsonObject(existing + ("mcp" to nextMap))
        mcpServers != null -> JsonObject(existing + ("mcpServers" to nextMap))
        else -> nextMap
    }
}

private sealed class JsonFileRead {
    object Missing : JsonFileRead()
    data class Ok(val value: JsonObject) : JsonFileRead()
    data class Invalid(val error: String) : JsonFileRead()
}

private fun readJsonObjectFile(path: Path): JsonFileRead {
    if (!Files.exists(path)) return JsonFileRead.Missing
    val text = try {
        Files.readString(path)
    } catch (_: NoSuchFileException) {
        return JsonFileRead.Missing
    } catch (e: Exception) {
        return JsonFileRead.Invalid("读取 $path 失败：${e.message}")
    }
    val parsed = try {
        Json.parseToJsonElement(text)
    } catch (e: Exception) {
        return JsonFileRead.Invalid("$path 解析失败：${e.message}")
    }
    return if (parsed is JsonObject) {
        JsonFileRead.Ok(parsed)
    } else {
        JsonFileRead.Invalid("$path 顶层不是对象")
    }
}

/**
 * 对 `mcp.json` 执行一次「锁内读-改-写」的增量维护。
 *
 * - `isWindows == false`：直接返回 `SKIPPED_NON_WINDOWS`，不碰任何文件；
 * - 读不出 / 解析失败 / 顶层非对象 / 锁超时：抛 `IllegalStateException`，**原文件保留**；
 * - 解析后 JSON 值与合并结果语义相同（含仅空白差异）：返回 `UNCHANGED`，不写盘；
 * - 其余：原子落盘并返回 `CREATED` / `UPDATED`。
 */
fun syncComputerUseMcpEntry(
    mcpPath: Path,
    coreBinary: Path,
    isWindows: Boolean,
): McpEntrySyncOutcome {
    if (!isWindows) return McpEntrySyncOutcome.SKIPPED_NON_WINDOWS
    val coreText = coreBinary.toAbsolutePath().toString()
    val absoluteMcpPath = mcpPath.toAbsolutePath()
    absoluteMcpPath.parent?.let { parent -> Files.createDirectories(parent) }
    val fileName = absoluteMcpPath.fileName.toString()
    val lockPath = absoluteMcpPath.resolveSibling("$fileName.lock")
    val lock = FileLock.tryAcquire(lockPath)
        ?: throw IllegalStateException("failed to acquire file lock: $lockPath")
    try {
        val existing = when (val read = readJsonObjectFile(absoluteMcpPath)) {
            JsonFileRead.Missing -> null
            is JsonFileRead.Ok -> read.value
            is JsonFileRead.Invalid -> throw IllegalStateException(
                "拒绝覆盖 mcp.json：${read.error}（文件存在但读不出来，原文件保留）",
            )
        }
        val merged = mergeComputerUseEntry(existing, coreText)
        // 解析后 JSON 值语义相同（仅空白差异也视为未变）：不写盘
        if (existing != null && existing == merged) return McpEntrySyncOutcome.UNCHANGED
        val text = SettingsStore.canonicalText(merged)
        val tmpPath = absoluteMcpPath.resolveSibling("$fileName.tmp")
        FileLock.writeFileAtomic(absoluteMcpPath, text, tmpPath)
        return if (existing == null) McpEntrySyncOutcome.CREATED else McpEntrySyncOutcome.UPDATED
    } finally {
        lock.close()
    }
}
