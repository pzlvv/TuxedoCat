#!/usr/bin/env node
/**
 * 电脑操控（`computer-use`）桩 MCP 服务器（`specs/072-computer-use/spec.md` 追溯矩阵）。
 *
 * 只按 MCP stdio 协议应答：`initialize`（带 instructions）/ `tools/list`（同一工具集与
 * 注解）/ `tools/call`（少量工具给出可断言的事实：capabilities / list_apps / get_app /
 * get_windows / get_accessibility_tree / screenshot 图片块 / type_text / click / wait）；
 * 需要授权时主动发 `elicitation/create`；`wait` 可被 `notifications/cancelled` 取消。
 *
 * 用法：`node computerUseStubServer.cjs [<call-log-path>]`
 * 调用日志逐行追加 `call:<tool>` / `cancelled:<requestId>`，供用例断言「拒绝后未调用服务器」。
 */

const fs = require('fs');

const logPath = process.argv[2] || '';
const log = (line) => {
  if (logPath) {
    try {
      fs.appendFileSync(logPath, line + '\n');
    } catch {
      /* 日志失败不影响协议 */
    }
  }
};

const READ_ONLY = [
  'capabilities',
  'list_apps',
  'find_apps',
  'get_app',
  'get_windows',
  'get_accessibility_tree',
  'list_actions',
  'get_action_schema',
  'screenshot',
  'wait',
];
const ALL_TOOLS = [
  ...READ_ONLY,
  'launch_app',
  'show_window',
  'activate_app',
  'invoke',
  'perform_action',
  'set_value',
  'select_text',
  'click',
  'mouse_move',
  'toggle_mouse',
  'drag',
  'scroll',
  'type_text',
  'paste',
  'press_key',
  'send_key_event',
];

const INSTRUCTIONS =
  'Computer use stub instructions: call capabilities first; prefer get_accessibility_tree; STALE_SNAPSHOT means re-read the tree.';

// 1x1 透明 PNG（结构自洽，客户端按既有 PNG 校验口径接受）
const TINY_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

let nextServerRequestId = 1;
const pendingElicitations = new Map();
const waitTimers = new Map();
let appApproved = false;
let systemInputApproved = false;

function send(message) {
  process.stdout.write(JSON.stringify(message) + '\n');
}

function elide(text) {
  return JSON.stringify(text);
}

function textResult(requestId, payload) {
  send({
    jsonrpc: '2.0',
    id: requestId,
    result: { content: [{ type: 'text', text: typeof payload === 'string' ? payload : elide(payload) }] },
  });
}

function errorResult(requestId, code, message) {
  send({
    jsonrpc: '2.0',
    id: requestId,
    result: {
      content: [{ type: 'text', text: JSON.stringify({ code, message }) }],
      isError: true,
    },
  });
}

function elicit(requestId, message, requestedSchema, onOutcome) {
  const id = nextServerRequestId++;
  pendingElicitations.set(id, { requestId, onOutcome });
  send({
    jsonrpc: '2.0',
    id,
    method: 'elicitation/create',
    params: { message, requestedSchema },
  });
}

const APP_CONSENT_SCHEMA = {
  type: 'object',
  properties: {
    decision: {
      type: 'string',
      title: 'App access',
      enum: ['allow_session', 'allow_always', 'deny'],
      enumNames: ['允许（本次连接）', '始终允许', '拒绝'],
    },
  },
  required: ['decision'],
};

const SYSTEM_INPUT_SCHEMA = {
  type: 'object',
  properties: {
    allow: { type: 'boolean', title: '允许系统键盘与鼠标输入', default: false },
  },
  required: ['allow'],
};

function handleToolCall(requestId, name, args) {
  log('call:' + name);
  switch (name) {
    case 'capabilities':
      return textResult(requestId, {
        platform: 'windows',
        app_level_accessibility: false,
        keyboard_scopes: ['window'],
        system_input: true,
        session_locked: false,
        screen_capture_available: true,
        elevated: false,
        methods: ALL_TOOLS,
        coordinate_space: 'screenshot-pixels',
        browser: false,
      });
    case 'list_apps':
      return textResult(requestId, {
        apps: [
          {
            id: 'C:\\Demo\\demo.exe',
            identity: null,
            display_name: 'Demo App',
            is_running: true,
          },
        ],
      });
    case 'find_apps':
      return textResult(requestId, {
        query: args.query ?? null,
        apps: [
          {
            id: 'C:\\Demo\\demo.exe',
            identity: null,
            display_name: 'Demo App',
            is_running: true,
          },
        ],
      });
    case 'get_app': {
      if (appApproved) {
        return textResult(requestId, {
          app: 'app-1',
          id: args.selector,
          identity: null,
          display_name: 'Demo App',
          is_running: true,
          launched: false,
        });
      }
      return elicit(
        requestId,
        'Allow computer use to access the app "Demo App" (C:\\Demo\\demo.exe)?',
        APP_CONSENT_SCHEMA,
        (response) => {
          const decision =
            response && response.action === 'accept' && response.content ? response.content.decision : '';
          if (decision === 'allow_session' || decision === 'allow_always') {
            appApproved = true;
            textResult(requestId, {
              app: 'app-1',
              id: args.selector,
              identity: null,
              display_name: 'Demo App',
              is_running: true,
              launched: false,
            });
          } else {
            errorResult(requestId, 'APP_ACCESS_DENIED', 'access to app "Demo App" was denied');
          }
        },
      );
    }
    case 'get_windows':
      return textResult(requestId, {
        app: args.app,
        windows: [
          {
            window_id: 'win-1',
            app_name: 'Demo App',
            title: 'Demo Window',
            bounds: { x: 100, y: 100, width: 800, height: 600 },
            is_on_screen: true,
            on_current_space: true,
          },
        ],
      });
    case 'get_accessibility_tree':
      return textResult(requestId, {
        mode: args.show_diff ? 'diff' : 'full',
        window_id: args.window,
        changes: args.show_diff ? [] : undefined,
        tree: args.show_diff
          ? undefined
          : '[el-1] Window "Demo"\n  [el-2] Button "Save" actions=[invoke]\n  [el-3] Edit "Name" value="hello"',
        truncated: false,
        has_unreadable_elements: false,
        node_count: 3,
      });
    case 'screenshot':
      send({
        jsonrpc: '2.0',
        id: requestId,
        result: {
          content: [
            { type: 'image', mimeType: 'image/png', data: TINY_PNG_BASE64 },
            {
              type: 'text',
              text: JSON.stringify({ window_id: args.window, width: 1, height: 1 }),
            },
          ],
        },
      });
      return;
    case 'click':
      return textResult(requestId, {
        dispatched: true,
        window_id: args.window,
        mouse_button: args.mouse_button || 'left',
        route: 'window-messages',
        pointer_moved: false,
      });
    case 'type_text': {
      if (systemInputApproved) {
        return textResult(requestId, {
          dispatched: true,
          window_id: args.window,
          characters: String(args.text || '').length,
          route: 'system-input',
        });
      }
      return elicit(
        requestId,
        'Allow this computer-use connection to use system keyboard and mouse input?',
        SYSTEM_INPUT_SCHEMA,
        (response) => {
          if (response && response.action === 'accept' && response.content && response.content.allow === true) {
            systemInputApproved = true;
            textResult(requestId, {
              dispatched: true,
              window_id: args.window,
              characters: String(args.text || '').length,
              route: 'system-input',
            });
          } else {
            errorResult(
              requestId,
              'SYSTEM_INPUT_APPROVAL_REQUIRED',
              'the user refused system keyboard / mouse input for this connection',
            );
          }
        },
      );
    }
    case 'wait': {
      const ms = Math.min(Math.max(Number(args.ms) || 100, 100), 5000);
      const timer = setTimeout(() => {
        waitTimers.delete(requestId);
        textResult(requestId, { waited_ms: ms });
      }, ms);
      waitTimers.set(requestId, timer);
      return;
    }
    case 'get_action_schema':
      return textResult(requestId, {
        action: args.action,
        argument: {
          type: 'object',
          properties: { value: { type: 'string' } },
          required: ['value'],
        },
      });
    case 'get_accessibility_tree_snapshot':
      return textResult(requestId, {});
    default:
      return textResult(requestId, { dispatched: true });
  }
}

const readline = require('readline');
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  // 客户端对 elicitation/create 的响应
  if (!message.method && message.id !== undefined && pendingElicitations.has(message.id)) {
    const pending = pendingElicitations.get(message.id);
    pendingElicitations.delete(message.id);
    pending.onOutcome(message.result || { action: 'cancel' });
    return;
  }
  if (!message.method) {
    return;
  }
  if (message.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        protocolVersion: '2024-11-05',
        capabilities: { tools: {} },
        serverInfo: { name: 'computer-use', version: '1.0.0' },
        instructions: INSTRUCTIONS,
      },
    });
    return;
  }
  if (message.method === 'notifications/initialized') {
    return;
  }
  if (message.method === 'tools/list') {
    send({
      jsonrpc: '2.0',
      id: message.id,
      result: {
        tools: ALL_TOOLS.map((name) => ({
          name,
          description: `Stub computer-use tool: ${name}`,
          inputSchema: { type: 'object', properties: {}, additionalProperties: true },
          annotations: {
            readOnlyHint: READ_ONLY.includes(name),
            destructiveHint: !READ_ONLY.includes(name),
          },
        })),
      },
    });
    return;
  }
  if (message.method === 'tools/call') {
    const params = message.params || {};
    handleToolCall(message.id, params.name, params.arguments || {});
    return;
  }
  if (message.method === 'notifications/cancelled') {
    const requestId = message.params ? message.params.requestId : undefined;
    log('cancelled:' + requestId);
    const timer = waitTimers.get(requestId);
    if (timer) {
      clearTimeout(timer);
      waitTimers.delete(requestId);
      errorResult(requestId, 'OPERATION_CANCELED', 'the operation was canceled');
    }
  }
});
