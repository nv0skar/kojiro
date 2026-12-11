//! MCP: a client hub exposing configured servers' tools to the model, and `kojiro mcp`,
//! an stdio server that lets any MCP host (including kojiro itself) manage the settings.

use anyhow::Result;
use rmcp::{
    ServiceExt,
    handler::server::wrapper::{Json, Parameters},
    model::{CallToolRequestParams, Tool},
    service::{RoleClient, RunningService},
    tool, tool_router,
    transport::TokioChildProcess,
};
use serde_json::{Value, json};

use crate::store::Settings;

pub struct Hub {
    servers: Vec<(String, RunningService<RoleClient, ()>, Vec<Tool>)>,
}

impl Hub {
    pub async fn connect(s: &Settings) -> Self {
        let mut servers = Vec::new();
        for (name, cmd) in &s.mcp_servers {
            let run = async {
                let mut it = cmd.split_whitespace();
                let mut c = tokio::process::Command::new(it.next().unwrap_or_default());
                c.args(it);
                let svc = ().serve(TokioChildProcess::new(c)?).await?;
                let tools = svc.list_all_tools().await?;
                anyhow::Ok((name.clone(), svc, tools))
            };
            match run.await {
                Ok(s) => servers.push(s),
                Err(e) => eprintln!("mcp {name}: {e:#}"),
            }
        }
        Self { servers }
    }

    /// OpenAI `tools` array; names are `server__tool`.
    pub fn openai_tools(&self) -> Vec<Value> {
        self.servers
            .iter()
            .flat_map(|(s, _, tools)| tools.iter().map(move |t| (s, t)))
            .map(|(s, t)| json!({"type": "function", "function": {
                "name": format!("{s}__{}", t.name),
                "description": t.description,
                "parameters": t.input_schema,
            }}))
            .collect()
    }

    pub async fn call(&self, name: &str, args: &str) -> String {
        let Some((srv, tool)) = name.split_once("__") else { return format!("unknown tool {name}") };
        let Some((_, svc, _)) = self.servers.iter().find(|(s, ..)| s == srv) else {
            return format!("unknown server {srv}");
        };
        let params = json!({"name": tool, "arguments": serde_json::from_str::<Value>(args).unwrap_or(json!({}))});
        let res = async { Ok::<_, anyhow::Error>(svc.call_tool(serde_json::from_value::<CallToolRequestParams>(params)?).await?) };
        match res.await {
            Ok(r) => serde_json::to_string(&r.content).unwrap_or_default(),
            Err(e) => format!("error: {e:#}"),
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Patch {
    /// JSON merge-patch (RFC 7396) applied to the settings object.
    patch: Value,
}

struct SettingsServer;

#[tool_router(server_handler)]
impl SettingsServer {
    #[tool(description = "Read kojiro settings (providers, mcp_servers, folders, system_prompt, auto_sort, active)")]
    fn get_settings(&self) -> Json<Settings> {
        Json(Settings::load())
    }

    #[tool(description = "Update kojiro settings with a JSON merge-patch; returns the new settings")]
    fn update_settings(&self, Parameters(Patch { patch }): Parameters<Patch>) -> Result<Json<Settings>, String> {
        let mut v = serde_json::to_value(Settings::load()).map_err(|e| e.to_string())?;
        json_patch::merge(&mut v, &patch);
        let s: Settings = serde_json::from_value(v).map_err(|e| e.to_string())?;
        s.save().map_err(|e| e.to_string())?;
        Ok(Json(s))
    }
}

pub async fn serve() -> Result<()> {
    SettingsServer.serve(rmcp::transport::stdio()).await?.waiting().await?;
    Ok(())
}
