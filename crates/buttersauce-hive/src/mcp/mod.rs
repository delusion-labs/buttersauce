//! Native Rust MCP registry (`~/.config/buttersauce/mcp.json` / `<repo>/mcp.json`).

pub mod client;
pub mod policy;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

use client::{
    discover_server_tools_with_timeout, invoke_server_tool, McpServerConfig, MCP_TIMEOUT,
};
use policy::{check_mcp_call, classify_tool_tier, CapabilityTier};

const MCP_REFRESH_DEADLINE: Duration = Duration::from_secs(20);
const MCP_REFRESH_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredMcpTool {
    pub qualified_name: String,
    pub server_name: String,
    pub tool_name: String,
    pub description: String,
    pub input_schema: Value,
    pub tier: CapabilityTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerHealthSnapshot {
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub connected: bool,
    pub tool_count: usize,
    pub error: Option<String>,
}

pub struct McpRegistry {
    client: reqwest::Client,
    config_path: Option<PathBuf>,
    servers: RwLock<Vec<McpServerConfig>>,
    tools: RwLock<HashMap<String, RegisteredMcpTool>>,
    status: RwLock<Vec<ServerHealthSnapshot>>,
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

pub fn default_mcp_config_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("BUTTERSAUCE_MCP_CONFIG") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let user_cfg = crate::config::default_home_dir().join(".config/buttersauce/mcp.json");
    if user_cfg.is_file() {
        return user_cfg;
    }
    crate::config::default_repo_dir().join("mcp.json")
}

pub fn parse_mcp_config_json(raw: &str) -> Result<Vec<McpServerConfig>, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|e| format!("parse mcp.json: {e}"))?;
    let mut servers = Vec::new();
    if let Some(map) = parsed.get("mcpServers").and_then(Value::as_object) {
        for (name, val) in map {
            let mut obj = val.clone();
            if let Some(m) = obj.as_object_mut() {
                m.entry("name").or_insert_with(|| json!(name));
            }
            if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(obj) {
                servers.push(cfg);
            }
        }
    } else if let Some(arr) = parsed.get("servers").and_then(Value::as_array) {
        for val in arr {
            if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(val.clone()) {
                servers.push(cfg);
            }
        }
    }
    Ok(servers)
}

impl McpRegistry {
    pub fn global() -> &'static Arc<Self> {
        static REG: OnceLock<Arc<McpRegistry>> = OnceLock::new();
        REG.get_or_init(|| Arc::new(Self::load_from_default()))
    }

    pub fn load_from_default() -> Self {
        Self::load_from_path(&default_mcp_config_path())
    }

    pub fn load_from_path(path: &Path) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let servers = if path.is_file() {
            match std::fs::read_to_string(path)
                .and_then(|raw| parse_mcp_config_json(&raw).map_err(std::io::Error::other))
            {
                Ok(list) => list,
                Err(err) => {
                    warn!(path = %path.display(), %err, "failed parsing MCP config");
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        Self {
            client,
            config_path: Some(path.to_path_buf()),
            servers: RwLock::new(servers),
            tools: RwLock::new(HashMap::new()),
            status: RwLock::new(Vec::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_servers_for_test(servers: Vec<McpServerConfig>) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            config_path: None,
            servers: RwLock::new(servers),
            tools: RwLock::new(HashMap::new()),
            status: RwLock::new(Vec::new()),
        }
    }

    pub async fn refresh(&self) -> Value {
        self.refresh_with_budget(MCP_REFRESH_DEADLINE, MCP_TIMEOUT)
            .await
    }

    pub(crate) async fn refresh_with_budget(
        &self,
        total_deadline: Duration,
        per_rpc_timeout: Duration,
    ) -> Value {
        let loaded = {
            if let Some(ref path) = self.config_path {
                if path.is_file() {
                    match std::fs::read_to_string(path)
                        .and_then(|raw| parse_mcp_config_json(&raw).map_err(std::io::Error::other))
                    {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            warn!(path = %path.display(), %err, "failed reloading MCP config during refresh");
                            match self.servers.read() {
                                Ok(g) => g.clone(),
                                Err(poisoned) => poisoned.into_inner().clone(),
                            }
                        }
                    }
                } else {
                    match self.servers.read() {
                        Ok(g) => g.clone(),
                        Err(poisoned) => poisoned.into_inner().clone(),
                    }
                }
            } else {
                match self.servers.read() {
                    Ok(g) => g.clone(),
                    Err(poisoned) => poisoned.into_inner().clone(),
                }
            }
        };
        match self.servers.write() {
            Ok(mut g) => *g = loaded.clone(),
            Err(poisoned) => *poisoned.into_inner() = loaded.clone(),
        }

        let mut next_tools = HashMap::new();
        let mut next_status: Vec<Option<ServerHealthSnapshot>> = vec![None; loaded.len()];
        let deadline_at = tokio::time::Instant::now() + total_deadline;
        let sem = Arc::new(tokio::sync::Semaphore::new(MCP_REFRESH_CONCURRENCY));
        let mut join_set = tokio::task::JoinSet::new();

        for (idx, srv) in loaded.iter().enumerate() {
            let transport = if srv.is_http() { "http" } else { "stdio" }.to_string();
            if !srv.enabled {
                next_status[idx] = Some(ServerHealthSnapshot {
                    name: srv.name.clone(),
                    transport,
                    enabled: false,
                    connected: false,
                    tool_count: 0,
                    error: None,
                });
                continue;
            }
            let client = self.client.clone();
            let srv_owned = srv.clone();
            let sem_c = Arc::clone(&sem);
            join_set.spawn(async move {
                let permit_res = tokio::time::timeout_at(deadline_at, sem_c.acquire_owned()).await;
                let _permit = match permit_res {
                    Ok(Ok(p)) => p,
                    Ok(Err(err)) => {
                        return (
                            idx,
                            srv_owned,
                            transport,
                            Err(format!("MCP refresh concurrency limiter closed: {err}")),
                        );
                    }
                    Err(_elapsed) => {
                        return (
                            idx,
                            srv_owned,
                            transport,
                            Err("MCP refresh overall deadline exceeded".to_string()),
                        );
                    }
                };
                let now = tokio::time::Instant::now();
                let Some(remaining) = deadline_at.checked_duration_since(now) else {
                    return (
                        idx,
                        srv_owned,
                        transport,
                        Err("MCP refresh overall deadline exceeded".to_string()),
                    );
                };
                if remaining.is_zero() {
                    return (
                        idx,
                        srv_owned,
                        transport,
                        Err("MCP refresh overall deadline exceeded".to_string()),
                    );
                }
                let effective_timeout = per_rpc_timeout.min(remaining);
                let res = match tokio::time::timeout_at(
                    deadline_at,
                    discover_server_tools_with_timeout(&client, &srv_owned, effective_timeout),
                )
                .await
                {
                    Ok(inner) => inner,
                    Err(_elapsed) => Err("MCP refresh overall deadline exceeded".to_string()),
                };
                (idx, srv_owned, transport, res)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok((idx, srv, transport, Ok(discovered))) => {
                    let count = discovered.len();
                    for tool in discovered {
                        let qname = format!(
                            "mcp__{}__{}",
                            sanitize_ident(&srv.name),
                            sanitize_ident(&tool.name)
                        );
                        let override_tier = srv
                            .tool_tiers
                            .get(&tool.name)
                            .map(String::as_str)
                            .or(srv.default_tier.as_deref());
                        let tier = classify_tool_tier(
                            &tool.name,
                            tool.annotations.as_ref(),
                            override_tier,
                        );
                        next_tools.insert(
                            qname.clone(),
                            RegisteredMcpTool {
                                qualified_name: qname,
                                server_name: srv.name.clone(),
                                tool_name: tool.name,
                                description: tool.description,
                                input_schema: tool.input_schema,
                                tier,
                            },
                        );
                    }
                    next_status[idx] = Some(ServerHealthSnapshot {
                        name: srv.name,
                        transport,
                        enabled: true,
                        connected: true,
                        tool_count: count,
                        error: None,
                    });
                }
                Ok((idx, srv, transport, Err(err))) => {
                    warn!(server = %srv.name, %err, "MCP server discovery failed");
                    next_status[idx] = Some(ServerHealthSnapshot {
                        name: srv.name,
                        transport,
                        enabled: true,
                        connected: false,
                        tool_count: 0,
                        error: Some(err),
                    });
                }
                Err(err) => {
                    warn!(%err, "MCP discovery task panicked or was cancelled");
                }
            }
        }

        let finalized_status: Vec<ServerHealthSnapshot> = loaded
            .iter()
            .zip(next_status)
            .map(|(srv, slot)| match slot {
                Some(snap) => snap,
                None => ServerHealthSnapshot {
                    name: srv.name.clone(),
                    transport: if srv.is_http() { "http" } else { "stdio" }.to_string(),
                    enabled: srv.enabled,
                    connected: false,
                    tool_count: 0,
                    error: Some("MCP discovery task did not produce status".to_string()),
                },
            })
            .collect();

        let total_tools = next_tools.len();
        match self.tools.write() {
            Ok(mut g) => *g = next_tools,
            Err(poisoned) => *poisoned.into_inner() = next_tools,
        }
        match self.status.write() {
            Ok(mut g) => *g = finalized_status,
            Err(poisoned) => *poisoned.into_inner() = finalized_status,
        }
        if !loaded.is_empty() {
            info!(
                servers = loaded.len(),
                tools = total_tools,
                "MCP registry refreshed"
            );
        }
        self.status_snapshot()
    }

    pub fn tool_schemas(&self) -> Vec<Value> {
        let Ok(g) = self.tools.read() else {
            return Vec::new();
        };
        g.values()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.qualified_name,
                        "description": format!(
                            "[MCP {}:{}] {}",
                            t.server_name,
                            t.tier.as_str(),
                            t.description
                        ),
                        "parameters": t.input_schema,
                    }
                })
            })
            .collect()
    }

    pub fn tier_for(&self, qualified_name: &str) -> Option<CapabilityTier> {
        self.tools
            .read()
            .ok()
            .and_then(|g| g.get(qualified_name).map(|t| t.tier))
    }

    pub fn status_snapshot(&self) -> Value {
        let servers = match self.status.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => {
                warn!("MCP status lock poisoned during status_snapshot; recovering");
                poisoned.into_inner().clone()
            }
        };
        let mut tools: Vec<RegisteredMcpTool> = match self.tools.read() {
            Ok(g) => g.values().cloned().collect(),
            Err(poisoned) => {
                warn!("MCP tools lock poisoned during status_snapshot; recovering");
                poisoned.into_inner().values().cloned().collect()
            }
        };
        tools.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        json!({
            "ok": true,
            "config_path": default_mcp_config_path().display().to_string(),
            "servers": servers,
            "tools": tools,
        })
    }

    pub async fn call_tool(&self, qualified_name: &str, args: &Value, hud_approved: bool) -> Value {
        let reg = self
            .tools
            .read()
            .ok()
            .and_then(|g| g.get(qualified_name).cloned());
        let Some(tool) = reg else {
            return json!({ "ok": false, "error": format!("unknown MCP tool `{qualified_name}`") });
        };
        let decision = check_mcp_call(tool.tier, hud_approved);
        if !decision.allowed {
            return json!({
                "ok": false,
                "error": decision.reason,
                "requires_hud_approval": decision.requires_hud_approval,
                "tier": tool.tier.as_str(),
            });
        }
        let srv = self
            .servers
            .read()
            .ok()
            .and_then(|g| g.iter().find(|s| s.name == tool.server_name).cloned());
        let Some(cfg) = srv else {
            return json!({ "ok": false, "error": format!("MCP server `{}` not configured", tool.server_name) });
        };
        match invoke_server_tool(&self.client, &cfg, &tool.tool_name, args.clone()).await {
            Ok(res) => json!({
                "ok": !res.is_error,
                "server": tool.server_name,
                "tool": tool.tool_name,
                "tier": tool.tier.as_str(),
                "text": res.text,
                "raw": res.raw,
            }),
            Err(e) => json!({
                "ok": false,
                "server": tool.server_name,
                "tool": tool.tool_name,
                "error": e,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};

    async fn fast_mcp_handler(Json(req): Json<Value>) -> Json<Value> {
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match method {
            "initialize" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fast-test", "version": "0.1.0" }
                }
            })),
            "tools/list" => Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "health_ping",
                            "description": "Quick health ping",
                            "inputSchema": { "type": "object", "properties": {} }
                        }
                    ]
                }
            })),
            _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        }
    }

    async fn hang_mcp_handler(Json(_req): Json<Value>) -> Json<Value> {
        std::future::pending::<()>().await;
        Json(json!({}))
    }

    fn http_server_cfg(name: &str, url: String) -> McpServerConfig {
        McpServerConfig {
            name: name.to_string(),
            enabled: true,
            transport: "http".to_string(),
            command: None,
            args: Vec::new(),
            url: Some(url),
            headers: HashMap::new(),
            env: HashMap::new(),
            default_tier: None,
            tool_tiers: HashMap::new(),
            cwd: None,
        }
    }

    #[tokio::test]
    async fn mcp_refresh_enforces_overall_deadline_when_servers_hang() {
        let app = Router::new()
            .route("/fast", post(fast_mcp_handler))
            .route("/hang", post(hang_mcp_handler));
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind test port failed: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr failed: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("test refresh server error: {err}");
            }
        });

        let reg = McpRegistry::from_servers_for_test(vec![
            http_server_cfg("hang-1", format!("http://{addr}/hang")),
            http_server_cfg("hang-2", format!("http://{addr}/hang")),
            http_server_cfg("hang-3", format!("http://{addr}/hang")),
            http_server_cfg("fast-ok", format!("http://{addr}/fast")),
        ]);

        let started = std::time::Instant::now();
        let snap = reg
            .refresh_with_budget(Duration::from_millis(350), Duration::from_secs(10))
            .await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(2),
            "refresh_with_budget stacked per-server timeouts instead of enforcing overall deadline: {elapsed:?}"
        );

        let servers = match snap.get("servers").and_then(Value::as_array) {
            Some(arr) => arr,
            None => panic!("expected servers array in refresh snapshot: {snap}"),
        };
        assert_eq!(servers.len(), 4);

        let fast_entry = servers
            .iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some("fast-ok"));
        assert_eq!(
            fast_entry
                .and_then(|s| s.get("connected"))
                .and_then(Value::as_bool),
            Some(true),
            "fast server should still connect when siblings hang: {snap}"
        );
        assert_eq!(
            fast_entry
                .and_then(|s| s.get("tool_count"))
                .and_then(Value::as_u64),
            Some(1)
        );

        for name in ["hang-1", "hang-2", "hang-3"] {
            let entry = servers
                .iter()
                .find(|s| s.get("name").and_then(Value::as_str) == Some(name));
            assert_eq!(
                entry
                    .and_then(|s| s.get("connected"))
                    .and_then(Value::as_bool),
                Some(false),
                "{name} must be disconnected after timeout"
            );
            let err_msg = entry
                .and_then(|s| s.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("");
            assert!(
                !err_msg.is_empty(),
                "{name} must record timeout error message"
            );
        }
    }
}
