//! Per-connection MCP subscriptions. Report receipt transitions only, never
//! poll the vault or include a private path, user text or a diff in a notice.
use super::Config;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::*,
    service::{RequestContext, SubscriptionContext},
    tool_handler,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::AbortHandle;

const PREFIX: &str = "obsidian-edit://proposal/";
const LIMIT: usize = 32;
const PERIOD: Duration = Duration::from_secs(2);
pub(crate) type Watches = Arc<Mutex<BTreeMap<String, AbortHandle>>>;

// Keep a complete example for clients that summarize unions and keyed maps.
// The stdio integration test submits this exact example after replacing discovery values.
const COPY_EXAMPLE: &str = concat!(
    "Use list_blocks on both notes. Replace the two revisions and block references. ",
    "The alias \"prev\" names the source note. Target its task and choose a list in the destination note. ",
    "Copy preserves status and descendants. Example ",
    r#"{"vault":"example","idempotency_key":"copy-1","#,
    r#""destination":{"path":"Today.md","revision":"DEST_REV"},"#,
    r#""sources":{"prev":{"path":"Yesterday.md","revision":"SRC_REV"}},"#,
    r#""operations":[{"op":"copy_task","id":"a","source":"prev","target":{"block_ref":"SRC_TASK"},"#,
    r#""destination":{"kind":"list","block_ref":"DEST_LIST"},"position":{"kind":"last"}}]}"#,
);

// Both tools accept Request. Keep the shared generated schema immutable.
fn semantic_schema(full: &Arc<JsonObject>) -> Arc<JsonObject> {
    static SCHEMA: std::sync::OnceLock<Arc<JsonObject>> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            let mut schema = (**full).clone();
            schema
                .get_mut("properties")
                .and_then(|fields| fields.pointer_mut("/operations/items/oneOf"))
                .and_then(serde_json::Value::as_array_mut)
                .expect("Request uses a tagged Edit union")
                .retain(|edit| {
                    edit.pointer("/properties/op/const")
                        .is_none_or(|op| op != "patch")
                });
            Arc::new(schema)
        })
        .clone()
}

impl Config {
    pub(crate) fn exposed_tools(&self) -> rmcp::handler::server::router::tool::ToolRouter<Self> {
        let mut router = Self::tool_router();
        if let Some(route) = router.map.get_mut("stage_attachment") {
            // ChatGPT requires a direct object property, without nullable wrappers or $ref.
            route.attr.meta = Some(MetaObject(serde_json::Map::from_iter([(
                "openai/fileParams".into(),
                serde_json::json!(["file"]),
            )])));
            let schema = Arc::make_mut(&mut route.attr.input_schema);
            schema["properties"]["file"] = serde_json::json!({
                "type":"object","additionalProperties":false,
                "description":"Native file. Omit when using url.",
                "properties":{"download_url":{"type":"string"},"file_id":{"type":"string"},"file_name":{"type":"string"},"mime_type":{"type":"string"}},
                "required":["download_url","file_id"]
            });
            schema["properties"]["url"]["type"] = "string".into();
            schema["properties"]["url"]["maxLength"] = 16384.into();
            schema.remove("$defs");
        }
        for name in ["preview_edits", "check_edit_conflicts"] {
            if let Some(route) = router.map.get_mut(name) {
                let intro = route.attr.description.as_deref().unwrap_or_default();
                route.attr.description = Some(format!("{intro} {COPY_EXAMPLE}").into());
                if !self.allow_patches {
                    route.attr.input_schema = semantic_schema(&route.attr.input_schema);
                }
            }
        }
        if self.tunnel_session {
            for tool in router.list_all() {
                if !matches!(
                    tool.name.as_ref(),
                    "get_edit_policy"
                        | "list_edit_queue"
                        | "list_edit_changes"
                        | "stage_attachment"
                        | "get_staged_attachment"
                        | "list_staged_attachments"
                        | "extend_staged_attachment"
                        | "discard_staged_attachment"
                        | "list_attachment_changes"
                        | "get_note_properties"
                        | "list_blocks"
                        | "preview_edits"
                        | "check_edit_conflicts"
                        | "apply_edits"
                        | "cancel_edits"
                        | "get_edit_status"
                ) {
                    router.remove_route(tool.name.as_ref());
                }
            }
        }
        router
    }

    pub(super) fn resource(&self, uri: &str) -> Result<String, ErrorData> {
        let r = uri
            .strip_prefix(PREFIX)
            .and_then(|id| self.lookup(id).ok())
            .and_then(|record| self.visible_receipt(record.output()).ok())
            .ok_or_else(|| ErrorData::invalid_params("Proposal unavailable", None))?;
        Ok(serde_json::json!({
            "status":r.status,"preview_version":r.preview_version,"expires_at_unix":r.expires_at_unix,
            "transfer":r.transfer,"rebased":r.resolution.rebased,"conflicts":r.conflicts
        }).to_string())
    }
}

#[tool_handler(router = self.exposed_tools())]
impl ServerHandler for Config {
    fn get_info(&self) -> ServerConfig {
        if self.tunnel_session {
            return ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        }
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_resources_subscribe()
                .build(),
        )
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        let mut result = ListResourceTemplatesResult::default();
        result.resource_templates.push(ResourceTemplate::new(
            format!("{PREFIX}{{proposal_id}}"),
            "Writer proposal status",
        ));
        Ok(result)
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        Ok(ReadResourceResult::new(vec![ResourceContents::text(
            self.resource(&request.uri)?,
            request.uri,
        )])
        .into())
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        let mut accepted = SubscriptionFilter::new();
        if let Some(uris) = &requested.resource_subscriptions {
            accepted.resource_subscriptions = Some(
                uris.iter()
                    .take(LIMIT)
                    .filter(|uri| self.resource(uri).is_ok())
                    .cloned()
                    .collect(),
            );
        }
        Some(accepted)
    }

    async fn listen(&self, ctx: SubscriptionContext) -> Result<(), ErrorData> {
        let mut seen = ctx
            .accepted()
            .resource_subscriptions
            .iter()
            .flatten()
            .map(|uri| (uri, self.resource(uri).ok()))
            .collect::<BTreeMap<_, _>>();
        loop {
            tokio::select! {
                _=ctx.cancelled()=>return Ok(()),
                _=tokio::time::sleep(PERIOD)=>{}
            }
            for (uri, last) in &mut seen {
                let current = self.resource(uri).ok();
                if *last != current {
                    if ctx
                        .sink()
                        .notify_resource_updated((*uri).clone())
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                    *last = current;
                }
            }
        }
    }

    // Clients using an initialize handshake use the older subscription pair.
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        let uri = request.uri;
        let mut last = self.resource(&uri)?;
        let mut watches = self.watches.lock().unwrap();
        if watches.contains_key(&uri) {
            return Ok(());
        }
        if watches.len() >= LIMIT {
            return Err(ErrorData::invalid_params(
                "Too many active proposal watches",
                None,
            ));
        }
        let cfg = self.clone();
        let name = uri.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(PERIOD).await;
                let Ok(current) = cfg.resource(&name) else {
                    break;
                };
                if last != current {
                    if ctx
                        .peer
                        .notify_resource_updated(ResourceUpdatedNotificationParam::new(
                            name.clone(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    last = current;
                }
            }
            cfg.watches.lock().unwrap().remove(&name);
        });
        watches.insert(uri, task.abort_handle());
        Ok(())
    }

    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if let Some(task) = self.watches.lock().unwrap().remove(&request.uri) {
            task.abort();
        }
        Ok(())
    }
}
