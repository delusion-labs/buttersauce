//! JSON-RPC 2.0 MCP transport client (sandboxed `bwrap` stdio & Streamable HTTP).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_MODERN_VERSION: &str = "2026-07-28";
pub(crate) const MCP_TIMEOUT: Duration = Duration::from_secs(15);
const MCP_REAP_TIMEOUT: Duration = Duration::from_secs(2);

fn mcp_client_info() -> Value {
    json!({ "name": "buttersauce-hive", "version": env!("CARGO_PKG_VERSION") })
}

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MCP_MODERN_VERSION,
        "io.modelcontextprotocol/clientInfo": mcp_client_info(),
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

fn with_modern_params(params: Value) -> Value {
    let mut obj = match params {
        Value::Object(map) => map,
        Value::Null => serde_json::Map::new(),
        other => {
            let mut map = serde_json::Map::new();
            map.insert("value".into(), other);
            map
        }
    };
    obj.insert("_meta".into(), modern_meta());
    Value::Object(obj)
}

fn looks_like_modern_discover(result: &Value) -> bool {
    result
        .get("supportedVersions")
        .and_then(Value::as_array)
        .is_some()
        || result
            .pointer("/_meta/io.modelcontextprotocol~1serverInfo")
            .is_some()
        || result
            .pointer("/_meta/io.modelcontextprotocol~1protocolVersion")
            .is_some()
        || result
            .pointer("/_meta/io.modelcontextprotocol~1version")
            .is_some()
        || result
            .get("capabilities")
            .and_then(Value::as_object)
            .is_some()
        || result.get("tools").and_then(Value::as_array).is_some()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub default_tier: Option<String>,
    #[serde(default)]
    pub tool_tiers: HashMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_schema", rename = "inputSchema")]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Option<Value>,
}

fn default_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone)]
pub struct McpCallResult {
    pub text: String,
    pub raw: Value,
    pub is_error: bool,
}

impl McpServerConfig {
    pub fn is_http(&self) -> bool {
        self.transport.eq_ignore_ascii_case("http")
            || self.transport.eq_ignore_ascii_case("streamable_http")
            || (self.command.as_deref().unwrap_or("").trim().is_empty()
                && self
                    .url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("http://") || u.starts_with("https://")))
    }
}

fn parse_sse_or_json(content_type: &str, body: &str) -> Result<Value, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    if content_type.contains("text/event-stream")
        || trimmed.starts_with("event:")
        || trimmed.starts_with("data:")
    {
        let mut last_json = None;
        for line in trimmed.lines() {
            let line = line.trim();
            if let Some(payload) = line.strip_prefix("data:") {
                let payload = payload.trim();
                if payload == "[DONE]" || payload.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(payload) {
                    last_json = Some(v);
                }
            }
        }
        if let Some(v) = last_json {
            return Ok(v);
        }
    }
    serde_json::from_str(trimmed).map_err(|e| format!("invalid MCP HTTP JSON response: {e}"))
}

async fn http_rpc(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    session_id: &mut Option<String>,
    payload: &Value,
    timeout: Duration,
    modern: bool,
) -> Result<Value, String> {
    let body = if modern {
        let mut cloned = payload.clone();
        let params = cloned.get("params").cloned().unwrap_or(json!({}));
        cloned["params"] = with_modern_params(params);
        cloned
    } else {
        payload.clone()
    };
    let mut req = client
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .timeout(timeout)
        .json(&body);
    if modern {
        req = req.header("MCP-Protocol-Version", MCP_MODERN_VERSION);
    }
    if let Some(sid) = session_id {
        req = req.header("Mcp-Session-Id", sid.as_str());
    }
    for (k, v) in headers {
        if !k.trim().is_empty() {
            req = req.header(k.trim(), v.as_str());
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("MCP HTTP request failed: {e}"))?;
    let status = resp.status();
    if let Some(sid) = resp
        .headers()
        .get("Mcp-Session-Id")
        .and_then(|h| h.to_str().ok())
    {
        *session_id = Some(sid.to_string());
    }
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("read MCP HTTP response: {e}"))?;
    if !status.is_success() {
        return Err(format!("MCP HTTP {status}: {body}"));
    }
    let parsed = parse_sse_or_json(&ctype, &body)?;
    if let Some(err) = parsed.get("error") {
        return Err(format!("MCP JSON-RPC error: {err}"));
    }
    Ok(parsed)
}

async fn http_initialize(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    timeout: Duration,
) -> Result<Option<String>, String> {
    let mut session_id = None;
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "buttersauce-hive", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let _init_resp = http_rpc(
        client,
        url,
        headers,
        &mut session_id,
        &init_req,
        timeout,
        false,
    )
    .await?;
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    if let Err(err) = http_rpc(
        client,
        url,
        headers,
        &mut session_id,
        &notif,
        timeout,
        false,
    )
    .await
    {
        tracing::debug!(%url, %err, "MCP HTTP notifications/initialized returned error");
    }
    Ok(session_id)
}

async fn http_open(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    timeout: Duration,
) -> Result<(bool, Option<String>), String> {
    let mut unused_sid = None;
    let discover = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": {}
    });
    if let Ok(resp) = http_rpc(
        client,
        url,
        headers,
        &mut unused_sid,
        &discover,
        timeout,
        true,
    )
    .await
    {
        if resp.get("result").is_some_and(looks_like_modern_discover) {
            return Ok((true, None));
        }
    }
    let sid = http_initialize(client, url, headers, timeout).await?;
    Ok((false, sid))
}

async fn write_stdio_json(
    stdin: &mut tokio::process::ChildStdin,
    val: &Value,
    label: &str,
    timeout: Duration,
) -> Result<(), String> {
    let mut line = serde_json::to_string(val).map_err(|e| e.to_string())?;
    line.push('\n');
    match tokio::time::timeout(timeout, async {
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("write MCP {label}: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("flush MCP {label}: {e}"))?;
        Ok::<(), String>(())
    })
    .await
    {
        Ok(res) => res,
        Err(_elapsed) => Err(format!("MCP stdio timed out writing {label}")),
    }
}

async fn terminate_and_reap_child(child: &mut tokio::process::Child, server_name: &str) {
    if let Err(err) = child.start_kill() {
        if err.kind() != std::io::ErrorKind::InvalidInput {
            tracing::debug!(server = %server_name, %err, "MCP stdio start_kill returned error");
        }
    }
    match tokio::time::timeout(MCP_REAP_TIMEOUT, child.wait()).await {
        Ok(Ok(_status)) => {}
        Ok(Err(err)) => {
            tracing::warn!(server = %server_name, %err, "MCP stdio child wait failed after kill");
        }
        Err(_elapsed) => {
            tracing::warn!(server = %server_name, "MCP stdio child did not exit within reap timeout");
        }
    }
}

async fn stdio_exchange_with_timeout(
    cfg: &McpServerConfig,
    method: &str,
    params: Value,
    timeout: Duration,
    observed_pid: Option<&mut Option<u32>>,
) -> Result<Value, String> {
    let cmd = cfg
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("MCP server `{}` missing stdio command", cfg.name))?;
    let env_list: Vec<(String, String)> = cfg
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let cwd_pb = cfg.cwd.as_deref().map(PathBuf::from);
    let mut child =
        buttersauce_sandbox::spawn_mcp_stdio_bwrap(cmd, &cfg.args, &env_list, cwd_pb.as_deref())
            .await
            .map_err(|e| e.0)?;
    if let Some(slot) = observed_pid {
        *slot = child.id();
    }

    let exchange_res: Result<Value, String> = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP stdio child missing stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP stdio child missing stdout".to_string())?;
        let mut reader = BufReader::new(stdout).lines();

        write_stdio_json(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "server/discover",
                "params": with_modern_params(json!({})),
            }),
            "server/discover",
            timeout,
        )
        .await?;

        let discover_reply = read_matching_id(&mut reader, 1, timeout).await.ok();
        let modern = discover_reply
            .as_ref()
            .and_then(|v| v.get("result"))
            .is_some_and(looks_like_modern_discover);

        if modern {
            write_stdio_json(
                &mut stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": method,
                    "params": with_modern_params(params),
                }),
                method,
                timeout,
            )
            .await?;
            let resp = read_matching_id(&mut reader, 2, timeout).await?;
            if let Some(err) = resp.get("error") {
                return Err(format!("MCP `{}` error: {err}", cfg.name));
            }
            return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
        }

        write_stdio_json(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": mcp_client_info()
                }
            }),
            "initialize",
            timeout,
        )
        .await?;

        let _init_reply = read_matching_id(&mut reader, 2, timeout).await?;

        write_stdio_json(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            "initialized",
            timeout,
        )
        .await?;

        write_stdio_json(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": method,
                "params": params,
            }),
            method,
            timeout,
        )
        .await?;

        let resp = read_matching_id(&mut reader, 3, timeout).await?;
        if let Some(err) = resp.get("error") {
            return Err(format!("MCP `{}` error: {err}", cfg.name));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }
    .await;

    terminate_and_reap_child(&mut child, &cfg.name).await;
    exchange_res
}

async fn read_matching_id(
    reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    expected_id: i64,
    timeout: Duration,
) -> Result<Value, String> {
    match tokio::time::timeout(timeout, async {
        loop {
            match reader.next_line().await {
                Ok(Some(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(trimmed) {
                        Ok(val) => {
                            if val.get("id").and_then(Value::as_i64) == Some(expected_id) {
                                return Ok(val);
                            }
                        }
                        Err(err) => {
                            tracing::debug!(%err, "ignoring non-JSON line on MCP stdio stdout");
                        }
                    }
                }
                Ok(None) => return Err("MCP stdio EOF before JSON-RPC reply".into()),
                Err(err) => return Err(format!("MCP stdio read failed: {err}")),
            }
        }
    })
    .await
    {
        Ok(res) => res,
        Err(_elapsed) => Err("MCP stdio timed out waiting for reply".to_string()),
    }
}

pub(crate) async fn discover_server_tools_with_timeout(
    client: &reqwest::Client,
    cfg: &McpServerConfig,
    timeout: Duration,
) -> Result<Vec<McpToolInfo>, String> {
    let result = if cfg.is_http() {
        let url = cfg
            .url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("MCP HTTP server `{}` missing url", cfg.name))?;
        let (modern, mut sid) = http_open(client, url, &cfg.headers, timeout).await?;
        let resp = http_rpc(
            client,
            url,
            &cfg.headers,
            &mut sid,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
            timeout,
            modern,
        )
        .await?;
        resp.get("result").cloned().unwrap_or(Value::Null)
    } else {
        stdio_exchange_with_timeout(cfg, "tools/list", json!({}), timeout, None).await?
    };

    let arr = result
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "MCP tools/list missing `tools` array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        match serde_json::from_value::<McpToolInfo>(item.clone()) {
            Ok(info) => out.push(info),
            Err(err) => {
                tracing::warn!(server = %cfg.name, %err, "skipping malformed MCP tool entry");
            }
        }
    }
    Ok(out)
}

pub async fn invoke_server_tool(
    client: &reqwest::Client,
    cfg: &McpServerConfig,
    tool_name: &str,
    arguments: Value,
) -> Result<McpCallResult, String> {
    let result = if cfg.is_http() {
        let url = cfg
            .url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("MCP HTTP server `{}` missing url", cfg.name))?;
        let (modern, mut sid) = http_open(client, url, &cfg.headers, MCP_TIMEOUT).await?;
        let resp = http_rpc(
            client,
            url,
            &cfg.headers,
            &mut sid,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": tool_name, "arguments": arguments }
            }),
            MCP_TIMEOUT,
            modern,
        )
        .await?;
        resp.get("result").cloned().unwrap_or(Value::Null)
    } else {
        stdio_exchange_with_timeout(
            cfg,
            "tools/call",
            json!({ "name": tool_name, "arguments": arguments }),
            MCP_TIMEOUT,
            None,
        )
        .await?
    };

    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| result.to_string());
    Ok(McpCallResult {
        text,
        raw: result,
        is_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};

    async fn test_mcp_handler(Json(req): Json<Value>) -> Json<Value> {
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match method {
            "initialize" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "test-server", "version": "0.1.0" }
                }
            })),
            "tools/list" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "ping_sensor",
                            "description": "Read a simulated sensor value",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "unit": { "type": "string" } },
                                "required": ["unit"]
                            },
                            "annotations": { "readOnlyHint": true }
                        }
                    ]
                }
            })),
            "tools/call" => {
                let unit = req
                    .pointer("/params/arguments/unit")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "isError": false,
                        "content": [{ "type": "text", "text": format!("sensor:{unit}:42C") }]
                    }
                }))
            }
            _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        }
    }

    #[tokio::test]
    async fn mcp_http_client_discovers_and_calls_tool_over_local_axum_test_server() {
        let app = Router::new().route("/mcp", post(test_mcp_handler));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test port");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("test axum server error: {err}");
            }
        });

        let cfg = McpServerConfig {
            name: "lab-sensor".into(),
            enabled: true,
            transport: "http".into(),
            command: None,
            args: vec![],
            url: Some(format!("http://{addr}/mcp")),
            headers: HashMap::new(),
            env: HashMap::new(),
            default_tier: None,
            tool_tiers: HashMap::new(),
            cwd: None,
        };
        let client = reqwest::Client::new();
        let tools = discover_server_tools_with_timeout(&client, &cfg, MCP_TIMEOUT)
            .await
            .expect("discover tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "ping_sensor");

        let res = invoke_server_tool(&client, &cfg, "ping_sensor", json!({ "unit": "gpu0" }))
            .await
            .expect("call tool");
        assert!(!res.is_error);
        assert_eq!(res.text, "sensor:gpu0:42C");
    }

    async fn modern_mcp_handler(
        headers: axum::http::HeaderMap,
        Json(req): Json<Value>,
    ) -> Json<Value> {
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").cloned().unwrap_or(json!(1));
        let ver = headers
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if method != "notifications/initialized" {
            assert_eq!(ver, MCP_MODERN_VERSION);
            assert_eq!(
                req.pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
                    .and_then(Value::as_str),
                Some(MCP_MODERN_VERSION)
            );
        }
        match method {
            "server/discover" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "resultType": "complete",
                    "supportedVersions": [MCP_MODERN_VERSION],
                    "capabilities": { "tools": {} },
                    "_meta": {
                        "io.modelcontextprotocol/serverInfo": { "name": "modern-mcp", "version": "0.1.0" }
                    }
                }
            })),
            "initialize" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "initialize retired" }
            })),
            "tools/list" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "modern_ping",
                        "description": "Modern ping",
                        "inputSchema": { "type": "object", "properties": {} }
                    }]
                }
            })),
            "tools/call" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "isError": false,
                    "content": [{ "type": "text", "text": "modern:ok" }]
                }
            })),
            _ => Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601 } })),
        }
    }

    #[tokio::test]
    async fn mcp_http_client_talks_stateless_2026_07_28_without_initialize() {
        let app = Router::new().route("/mcp", post(modern_mcp_handler));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test port");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("test axum server error: {err}");
            }
        });

        let cfg = McpServerConfig {
            name: "modern-lab".into(),
            enabled: true,
            transport: "http".into(),
            command: None,
            args: vec![],
            url: Some(format!("http://{addr}/mcp")),
            headers: HashMap::new(),
            env: HashMap::new(),
            default_tier: None,
            tool_tiers: HashMap::new(),
            cwd: None,
        };
        let client = reqwest::Client::new();
        let tools = discover_server_tools_with_timeout(&client, &cfg, MCP_TIMEOUT)
            .await
            .expect("modern discover tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "modern_ping");

        let res = invoke_server_tool(&client, &cfg, "modern_ping", json!({}))
            .await
            .expect("modern call tool");
        assert!(!res.is_error);
        assert_eq!(res.text, "modern:ok");
    }

    #[tokio::test]
    async fn stdio_exchange_times_out_stalled_child_and_reaps_process() {
        let cfg = McpServerConfig {
            name: "stalled-stdio".into(),
            enabled: true,
            transport: "stdio".into(),
            command: Some("sleep".into()),
            args: vec!["30".into()],
            url: None,
            headers: HashMap::new(),
            env: HashMap::new(),
            default_tier: None,
            tool_tiers: HashMap::new(),
            cwd: None,
        };
        let mut child_pid: Option<u32> = None;
        let started = std::time::Instant::now();
        let res = stdio_exchange_with_timeout(
            &cfg,
            "tools/list",
            json!({}),
            Duration::from_millis(250),
            Some(&mut child_pid),
        )
        .await;
        let elapsed = started.elapsed();

        assert!(
            res.is_err(),
            "stalled stdio MCP child must fail with timeout error"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "timeout + reap took too long: {elapsed:?}"
        );
        let pid = match child_pid {
            Some(p) => p,
            None => panic!("expected spawned stdio child PID to be recorded"),
        };
        let proc_dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        assert!(
            !proc_dir.exists(),
            "stdio child pid {pid} still exists under /proc after timeout cleanup"
        );
    }
}
