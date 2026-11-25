use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct IpcMessage {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub id: Option<String>,
    pub channel: String,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
}

pub fn get_initialization_script(session_token: &str) -> String {
    let base = r#"
    (function() {
      window.__lotus_session_token = "__SESSION_TOKEN_PLACEHOLDER__";

      // Capture all errors and logs to Rust stdout
      window.addEventListener('error', function(e) {
        window.ipc.postMessage(JSON.stringify({
          type: 'send',
          channel: 'log-console',
          args: ['[WINDOW ERROR] ' + e.message + ' at ' + e.filename + ':' + e.lineno]
        }));
      });
      window.addEventListener('unhandledrejection', function(e) {
        window.ipc.postMessage(JSON.stringify({
          type: 'send',
          channel: 'log-console',
          args: ['[UNHANDLED REJECTION] ' + (e.reason ? (e.reason.stack || e.reason) : 'unknown')]
        }));
      });
      const origLog = console.log;
      console.log = function(...args) {
        origLog.apply(console, args);
        window.ipc.postMessage(JSON.stringify({
          type: 'send',
          channel: 'log-console',
          args: args.map(a => typeof a === 'object' ? JSON.stringify(a) : String(a))
        }));
      };
      const origErr = console.error;
      console.error = function(...args) {
        origErr.apply(console, args);
        window.ipc.postMessage(JSON.stringify({
          type: 'send',
          channel: 'log-console',
          args: ['[JS ERROR] ' + args.map(a => typeof a === 'object' ? JSON.stringify(a) : String(a)).join(' ')]
        }));
      };

      window._pendingInvokes = {};
      window._ipcListeners = {};

      window.ipcRenderer = {
        send: function(channel, ...args) {
          window.ipc.postMessage(JSON.stringify({
            type: 'send',
            channel: channel,
            args: args
          }));
        },
        invoke: function(channel, ...args) {
          return new Promise(function(resolve, reject) {
            const id = Math.random().toString(36).slice(2) + Date.now();
            window._pendingInvokes[id] = { resolve: resolve, reject: reject };
            window.ipc.postMessage(JSON.stringify({
              type: 'invoke',
              id: id,
              channel: channel,
              args: args
            }));
          });
        },
        on: function(channel, callback) {
          if (!window._ipcListeners[channel]) {
            window._ipcListeners[channel] = [];
          }
          window._ipcListeners[channel].push(callback);
        },
        removeListener: function(channel, callback) {
          if (window._ipcListeners[channel]) {
            window._ipcListeners[channel] = window._ipcListeners[channel].filter(cb => cb !== callback);
          }
        }
      };

      // Compatibility with Electron require('electron')
      window.require = function(moduleName) {
        if (moduleName === 'electron') {
          return {
            ipcRenderer: window.ipcRenderer,
            shell: {
              openPath: function(p) { console.log("openPath:", p); }
            }
          };
        }
        if (moduleName === 'path') {
          return {
            join: function(...args) { return args.join('/'); },
            basename: function(p) { return (p || '').split('/').pop(); }
          };
        }
        return {};
      };

      window.__lotus_format_video_url = function(path) {
        return '/video/dancer.mov?path=' + encodeURIComponent(path) + '&token=' + window.__lotus_session_token;
      };

      window.__lotus_format_thumb_url = function(path) {
        return '/thumb?path=' + encodeURIComponent(path) + '&token=' + window.__lotus_session_token;
      };

      window.__lotus_format_webm_url = function(path) {
        return '/webm?path=' + encodeURIComponent(path) + '&token=' + window.__lotus_session_token;
      };

      window.__lotus_resolve_invoke = function(id, result, error) {
        if (window._pendingInvokes && window._pendingInvokes[id]) {
          if (error) {
            window._pendingInvokes[id].reject(new Error(error));
          } else {
            window._pendingInvokes[id].resolve(result);
          }
          delete window._pendingInvokes[id];
        }
      };

      window.__lotus_emit_event = function(channel, ...args) {
        if (window._ipcListeners && window._ipcListeners[channel]) {
          window._ipcListeners[channel].forEach(function(cb) {
            try {
              cb({ sender: window.ipcRenderer }, ...args);
            } catch (err) {
              console.error("Error in IPC listener for " + channel, err);
            }
          });
        }
      };

      console.log("LotusPrivé Native IPC bridge initialized with secure session token.");
    })();
    "#;

    base.replace("__SESSION_TOKEN_PLACEHOLDER__", session_token)
}
