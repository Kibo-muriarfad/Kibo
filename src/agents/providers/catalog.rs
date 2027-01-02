//! Model metadata returned by the connected provider. No built-in model names.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub context_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.id)
    }
}

const UNAVAILABLE: &str = "Model discovery unavailable.";
const FAILED: &str = "Unable to load models.";
const TOO_MANY: &str = "Model list exceeds the supported limit.";
const MAX_MODELS: usize = 8192;

/// Upper bound (16 MiB) for dynamic UTF-8 context budgets (covers up to ~5M-token models).
pub const MAX_DYNAMIC_CONTEXT_BYTES: usize = 16_777_216;

/// Infers a realistic context window (in tokens) when a provider catalog does not
/// advertise `context_window` / `context_length` for the selected model.
#[must_use]
pub fn infer_context_tokens(provider: crate::agents::Provider, model_id: &str) -> u64 {
    let lower = model_id.trim().to_ascii_lowercase();
    if !lower.is_empty() {
        if [
            "gemini-2",
            "gemini-1.5",
            "gemini-3",
            "gpt-4.1",
            "qwen3",
            "llama-4",
            "1m",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        {
            return 1_000_000;
        }
        if ["claude-", "o1", "o3", "o4", "gpt-5", "codex"]
            .iter()
            .any(|kw| lower.contains(kw))
        {
            return 200_000;
        }
        if ["gpt-4o", "gpt-4-turbo", "deepseek", "glm-4", "glm-5", "mistral-large"]
            .iter()
            .any(|kw| lower.contains(kw))
        {
            return 128_000;
        }
    }
    match provider {
        crate::agents::Provider::Anthropic | crate::agents::Provider::Claude => 200_000,
        crate::agents::Provider::OpenAI
        | crate::agents::Provider::Codex
        | crate::agents::Provider::Glm
        | crate::agents::Provider::DeepSeek
        | crate::agents::Provider::Custom => 128_000,
    }
}

/// Converts a token context window into a conservative UTF-8 byte budget (~3 bytes/token,
/// reserving up to 25% for output tokens, clamped to `16 KiB..=MAX_DYNAMIC_CONTEXT_BYTES`).
#[must_use]
pub fn context_tokens_to_byte_budget(
    context_tokens: u64,
    max_output_tokens: Option<u64>,
) -> usize {
    let reserve = max_output_tokens.unwrap_or(0).min(context_tokens / 4);
    let input_tokens = context_tokens.saturating_sub(reserve).max(context_tokens / 2);
    let bytes = input_tokens
        .saturating_mul(3)
        .clamp(16_384, MAX_DYNAMIC_CONTEXT_BYTES as u64);
    usize::try_from(bytes).unwrap_or(MAX_DYNAMIC_CONTEXT_BYTES)
}

/// Computes the dynamic UTF-8 context byte budget for any `(provider, model_id)`,
/// preferring provider-reported `catalog_context_tokens` and falling back to
/// [`infer_context_tokens`].
#[must_use]
pub fn dynamic_context_bytes_for_model(
    provider: crate::agents::Provider,
    model_id: &str,
    catalog_context_tokens: Option<u64>,
    max_output_tokens: Option<u64>,
) -> usize {
    let ctx_tokens = catalog_context_tokens
        .filter(|&n| n > 0)
        .unwrap_or_else(|| infer_context_tokens(provider, model_id));
    context_tokens_to_byte_budget(ctx_tokens, max_output_tokens)
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
}

fn list_url(raw: &str) -> Result<Url> {
    let mut url = endpoint(raw)?;
    let path = url.path().trim_end_matches('/');
    let base = [
        "/chat/completions",
        "/messages",
        "/responses",
        "/completions",
        "/chat",
    ]
    .iter()
    .find_map(|suffix| path.strip_suffix(suffix))
    .ok_or(UNAVAILABLE)?;
    url.set_path(&format!("{base}/models"));
    Ok(url)
}

pub struct Discovery(Call);
impl Discovery {
    pub fn new(profile: &Profile, project: &Project) -> Result<Self> {
        if profile.provider.cli().is_some() {
            return Err(UNAVAILABLE);
        }
        let url = list_url(&profile.url)?;
        if !profile.key.is_empty() && url.scheme() != "https" {
            return Err("Credentials require HTTPS.");
        }
        if profile.key.len() > 4096 || !profile.key.bytes().all(|c| c.is_ascii_graphic()) {
            return Err("Invalid credential.");
        }
        Ok(Self(
            Call {
                method: "GET",
                url,
                body: String::new(),
                format: Some(profile.format),
                key: profile.key.clone(),
                route: ApiRoute::default(),
            }
            .with_project_network(project),
        ))
    }

    pub async fn load(self) -> Result<Vec<Model>> {
        tokio::time::timeout(Duration::from_secs(25), self.pages())
            .await
            .map_err(|_| "Model discovery timed out.")?
    }

    async fn pages(self) -> Result<Vec<Model>> {
        let base = self.0;
        let mut url = base.url.clone();
        let mut models = BTreeMap::new();
        let mut cursors = BTreeSet::new();
        for _ in 0..32 {
            let request = Call {
                method: "GET",
                url,
                body: String::new(),
                format: base.format,
                key: base.key.clone(),
                route: base.route.clone(),
            };
            let Reply::Text(data) = request.send().await? else {
                return Err(FAILED);
            };
            let doc: Value = serde_json::from_str(&data).map_err(|_| FAILED)?;
            let rows = doc["data"]
                .as_array()
                .or_else(|| doc["models"].as_array())
                .ok_or(UNAVAILABLE)?;
            for item in rows {
                let Some(id) = item["id"]
                    .as_str()
                    .or_else(|| item.as_str())
                    .filter(|id| valid_id(id))
                else {
                    continue;
                };
                if !base.key.is_empty() && id.contains(base.key.as_str()) {
                    return Err(FAILED);
                }
                let capacity = |keys: &[&str]| {
                    keys.iter()
                        .find_map(|key| item[*key].as_u64().filter(|v| *v > 0))
                };
                models.insert(
                    id.to_owned(),
                    Model {
                        id: id.to_owned(),
                        context_tokens: capacity(&[
                            "context_length",
                            "max_context_tokens",
                            "context_window",
                            "input_token_limit",
                            "max_input_tokens",
                        ]),
                        max_output_tokens: capacity(&["max_output_tokens", "max_tokens"]),
                    },
                );
                if models.len() > MAX_MODELS {
                    return Err(TOO_MANY);
                }
            }
            if doc["has_more"] != true {
                return if models.is_empty() {
                    Err("No models available for this account.")
                } else {
                    Ok(models.into_values().collect())
                };
            }
            let cursor = doc["last_id"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(FAILED)?;
            if !cursors.insert(cursor.to_owned()) {
                return Err(FAILED);
            }
            url = base.url.clone();
            url.query_pairs_mut().append_pair("after_id", cursor);
        }
        Err(TOO_MANY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Provider;
    #[test]
    fn derive_catalog_only_from_the_approved_provider_route() {
        for (suffix, expected) in [
            ("/v1/responses", "/v1/models"),
            ("/chat/completions", "/models"),
            ("/v1/messages", "/v1/models"),
            ("/custom/chat/completions/", "/custom/models"),
        ] {
            assert_eq!(
                list_url(&format!("https://example.test{suffix}"))
                    .unwrap()
                    .path(),
                expected
            );
        }
        assert!(list_url("https://example.test/other").is_err());
    }
    #[tokio::test]
    async fn catalog_uses_only_provider_rows_and_follows_the_cursor() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut profile = Provider::Custom.profile();
        profile.url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        profile.format = Format::Messages;
        let job = Discovery::new(&profile, &Project::default()).unwrap();
        let server = async {
            for (query, body) in [
                (
                    "",
                    r#"{"data":[{"id":"first","max_input_tokens":8192}],"has_more":true,"last_id":"first"}"#,
                ),
                (
                    "?after_id=first",
                    r#"{"data":[{"id":"second"},{"id":"-invalid"}],"has_more":false}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    req.push(stream.read_u8().await.unwrap());
                }
                assert!(
                    String::from_utf8(req)
                        .unwrap()
                        .starts_with(&format!("GET /v1/models{query} HTTP/1.1"))
                );
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        };
        let ((), result) = tokio::join!(server, job.load());
        let models = result.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].context_tokens, Some(8192));
        assert_eq!(models[1].id, "second");
    }

    #[test]
    fn dynamic_context_window_resolves_catalog_and_model_family_defaults() {
        use crate::agents::Provider;
        assert_eq!(
            context_tokens_to_byte_budget(1_000_000, Some(256_000)),
            2_250_000
        );
        assert_eq!(context_tokens_to_byte_budget(32_000, Some(8_192)), 72_000);
        assert_eq!(
            infer_context_tokens(Provider::Anthropic, "claude-sonnet-4-5"),
            200_000
        );
        assert_eq!(
            infer_context_tokens(Provider::OpenAI, "gpt-4.1"),
            1_000_000
        );
        assert_eq!(
            infer_context_tokens(Provider::DeepSeek, "deepseek-reasoner"),
            128_000
        );
    }
}
