#![cfg(test)]

//! A call splits between a local command and the service, and the model gets
//! one answer.

use std::path::Path;
use std::sync::Arc;

use codex_core::config::ConfigBuilder;
use codex_extension_api::ConversationHistory;
use codex_extension_api::ExtensionData;
use codex_extension_api::NoopTurnItemEmitter;
use codex_extension_api::ThreadLifecycleContributor;
use codex_extension_api::ThreadStartInput;
use codex_extension_api::ToolCall;
use codex_extension_api::ToolCallSource;
use codex_extension_api::ToolContributor;
use codex_extension_api::ToolExecutor;
use codex_extension_api::ToolName;
use codex_extension_api::ToolPayload;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_model_provider::WorkspaceRoutingContext;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::TruncationPolicy;
use pretty_assertions::assert_eq;
use serde_json::Value as JsonValue;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::WebSearchExtension;
use super::WebSearchExtensionConfig;
use crate::routing::LocalBackend;
use crate::routing::ServedCommands;

const SEPARATOR: &str =
    "--------------------------------------------------------------------------------\n";

fn cite(ref_id: &str) -> String {
    format!("\u{e200}cite\u{e202}{ref_id}\u{e201}")
}

/// Writes a command that keeps each request it reads and answers with the
/// response.
fn local_command(dir: &Path, response: &JsonValue) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let answer = dir.join("answer.json");
    std::fs::write(&answer, response.to_string()).unwrap();
    let script = dir.join("webrun");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nn=$(ls {dir} | grep -c '^request')\ncat > {dir}/request$n.json\ncat {answer}\n",
            dir = dir.display(),
            answer = answer.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

async fn web_run(server: &MockServer, command: &Path) -> Arc<dyn ToolExecutor> {
    let home = tempfile::tempdir().unwrap();
    let mut config = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .fallback_cwd(Some(home.path().to_path_buf()))
        .build()
        .await
        .unwrap();
    config.web_search_mode.set(WebSearchMode::Live).unwrap();
    config.model_provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    let extension = WebSearchExtension {
        auth_manager: AuthManager::from_auth_for_testing(CodexAuth::from_api_key("dummy")),
    };
    let session_store = ExtensionData::new("session-1");
    let thread_store = ExtensionData::new("thread");
    thread_store.insert(WorkspaceRoutingContext::new(
        config.chatgpt_base_url.clone(),
    ));
    extension
        .on_thread_start(ThreadStartInput {
            config: &config,
            session_source: &SessionSource::Exec,
            persistent_thread_state_available: false,
            environments: &[],
            mcp_resource_client: None,
            extension_metrics: None,
            session_store: &session_store,
            thread_store: &thread_store,
        })
        .await;
    let established = thread_store.get::<WebSearchExtensionConfig>().unwrap();
    thread_store.insert(WebSearchExtensionConfig {
        local: Some(LocalBackend {
            command: command.as_os_str().to_owned(),
            served: ServedCommands::parse(None),
        }),
        ..(*established).clone()
    });
    let step_store = ExtensionData::new("step");
    step_store.insert(WebSearchMode::Live);
    let mut tools = extension.tools_for_step(&session_store, &thread_store, &step_store);
    assert_eq!(tools.len(), 1);
    tools.remove(0)
}

/// Returns the text the model gets for the call.
async fn call(tool: &Arc<dyn ToolExecutor>, arguments: JsonValue) -> String {
    let payload = ToolPayload::Function {
        arguments: arguments.to_string(),
    };
    let output = tool
        .handle(ToolCall {
            turn_id: "turn".into(),
            call_id: "search".into(),
            tool_name: ToolName::namespaced("web", "run"),
            model: "test-model".into(),
            codex_turn_metadata: None,
            truncation_policy: TruncationPolicy::Tokens(1000),
            source: ToolCallSource::Direct,
            conversation_history: ConversationHistory::default(),
            turn_item_emitter: Arc::new(NoopTurnItemEmitter),
            attachment_store: codex_core::passthrough_image_store(),
            ephemeral: false,
            environments: Vec::new(),
            payload: payload.clone(),
        })
        .await
        .expect("web.run answers");
    let ResponseInputItem::FunctionCallOutput { output, .. } =
        output.to_response_item("search", &payload)
    else {
        panic!("expected a function call output");
    };
    assert_eq!(output.success, None);
    match output.content_items() {
        Some([FunctionCallOutputContentItem::InputText { text }]) => text.clone(),
        items => panic!("expected one text item, got {items:?}"),
    }
}

fn request(dir: &Path, n: usize) -> JsonValue {
    serde_json::from_slice(&std::fs::read(dir.join(format!("request{n}.json"))).unwrap()).unwrap()
}

#[tokio::test]
async fn the_service_answers_only_what_the_local_command_does_not_serve() {
    let server = MockServer::start().await;
    let image_block = format!(
        "Ferris (https://rustacean.net/)\n{} \nImage URL: https://rustacean.net/ferris.png",
        cite("turn0image0")
    );
    Mock::given(method("POST"))
        .and(path("/v1/alpha/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "encrypted_output": null,
            "output": image_block,
            "results": [],
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let command = local_command(
        dir.path(),
        &json!({"encrypted_output": null, "output": "local block\n", "results": []}),
    );
    let tool = web_run(&server, &command).await;

    let answer = call(
        &tool,
        json!({
            "search_query": [{"q": "rust"}],
            "image_query": [{"q": "ferris"}],
            "response_length": "short",
        }),
    )
    .await;
    assert_eq!(answer, format!("local block\n{SEPARATOR}{image_block}"));
    let local = request(dir.path(), 0);
    assert_eq!(
        local["commands"],
        json!({"search_query": [{"q": "rust"}], "response_length": "short"})
    );
    assert_eq!(local.get("refs"), None);
    let remote: JsonValue = server.received_requests().await.unwrap()[0]
        .body_json()
        .unwrap();
    assert_eq!(
        remote["commands"],
        json!({"image_query": [{"q": "ferris"}], "response_length": "short"})
    );
    // Both parts belong to one session, and together they stay in the budget.
    assert_eq!(
        (&local["id"], &remote["id"]),
        (&json!("session-1"), &json!("session-1"))
    );
    assert_eq!(
        (&local["max_output_tokens"], &remote["max_output_tokens"]),
        (&json!(500), &json!(500))
    );

    // Opening the service's image ref runs locally, on the page it named.
    let answer = call(&tool, json!({"open": [{"ref_id": "turn0image0"}]})).await;
    assert_eq!(answer, "local block\n");
    let local = request(dir.path(), 1);
    assert_eq!(
        (&local["commands"], &local["refs"]),
        (
            &json!({"open": [{"ref_id": "turn0image0"}]}),
            &json!({"turn0image0": {"url": "https://rustacean.net/", "title": "Ferris"}}),
        )
    );
    assert_eq!(local["max_output_tokens"], json!(1000));
    server.verify().await;
}
