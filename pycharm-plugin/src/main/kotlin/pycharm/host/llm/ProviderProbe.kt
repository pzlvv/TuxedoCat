package pycharm.host.llm

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.time.Duration

/**
 * 设置面板的模型列表拉取（对齐 webviewMessageHandler 的 fetchProviderModels）。
 *
 * 协议不做自动探测：模型未显式配置协议时默认 Completion（OpenAI Chat Completions）。
 * v1 简化（有意留痕）：模型列表走 `GET {baseURL}/models`；不返回上下文窗口与限值事实，
 * 面板按空候选处理（只影响面板默认值，不影响 core 链路）。
 */
object ProviderProbe {
    const val DEEPSEEK_BASE_URL = "https://api.deepseek.com"
    private val client: HttpClient = HttpClient.newBuilder()
        .connectTimeout(Duration.ofSeconds(10))
        .build()

    private fun baseUrl(raw: String): String = raw.trimEnd('/')

    private fun getModels(baseURL: String, apiKey: String): List<String> = try {
        val request = HttpRequest.newBuilder()
            .uri(URI.create(baseUrl(baseURL) + "/models"))
            .header("Authorization", "Bearer $apiKey")
            .timeout(Duration.ofSeconds(10))
            .GET().build()
        val response = client.send(request, HttpResponse.BodyHandlers.ofString())
        if (response.statusCode() != 200) emptyList()
        else {
            val body = Json.parseToJsonElement(response.body())
            val data = (body as? JsonObject)?.get("data") as? JsonArray
            data?.mapNotNull { entry ->
                val id = (entry as? JsonObject)?.get("id") as? JsonPrimitive
                id?.takeIf { it.isString }?.content
            } ?: emptyList()
        }
    } catch (_: Exception) {
        emptyList()
    }

    /** 拉模型列表并回传（协议由模型级配置决定，缺省为 Completion） */
    fun fetch(message: JsonObject, sendToWebview: (JsonObject) -> Unit) {
        val baseURL = (message["baseURL"] as? JsonPrimitive)?.content ?: return
        val apiKey = (message["apiKey"] as? JsonPrimitive)?.content ?: ""
        val models = getModels(baseURL, apiKey)
        sendToWebview(buildJsonObject {
            put("type", "providerModelsFetched")
            put("models", buildJsonArray { models.forEach { add(JsonPrimitive(it)) } })
        })
    }
}
