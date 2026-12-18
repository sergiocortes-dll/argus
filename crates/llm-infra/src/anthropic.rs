use std::time::Duration;

use anthropic::types::beta::messages::{
    BetaCacheControlEphemeral, BetaContentBlock, BetaContentBlockDelta,
    BetaContentBlockStartEventContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaMessage,
    BetaMessageParam, BetaMessageStreamEvent, BetaOutputConfig, BetaStopDetails, BetaStopReason,
    BetaThinkingConfigAdaptive, BetaThinkingDisplayMode, BetaTool, BetaToolInputSchema,
    BetaToolResultBlockParam, MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError, Client, StreamError};
use llm::{
    Cancel, Conversation, Input, LlmError, LlmProvider, Reply, Stop, StreamEvent, ToolCall,
    ToolSpec, Usage,
};
use tokio::runtime::Runtime;

pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MAX_TOKENS: i64 = 64_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::XHigh,
            "max" => Self::Max,
            _ => return None,
        })
    }

    fn level(self) -> BetaEffortLevel {
        match self {
            Self::Low => BetaEffortLevel::Low,
            Self::Medium => BetaEffortLevel::Medium,
            Self::High => BetaEffortLevel::High,
            Self::XHigh => BetaEffortLevel::XHigh,
            Self::Max => BetaEffortLevel::Max,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnthropicConfig {
    pub model: String,
    pub effort: Effort,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub max_retries: Option<u32>,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.to_string(),
            effort: Effort::High,
            api_key: None,
            base_url: None,
            max_retries: None,
        }
    }
}

pub struct Anthropic {
    client: Client,
    model: String,
    effort: Effort,
    runtime: std::sync::Arc<Runtime>,
}

impl Anthropic {
    pub fn new(config: AnthropicConfig) -> Result<Self, LlmError> {
        let mut builder = match &config.api_key {
            Some(key) => Client::builder().api_key(key.clone()),
            None => anthropic::ClientBuilder::from_env(),
        };
        if let Some(url) = &config.base_url {
            builder = builder.base_url(url.clone());
        }
        if let Some(retries) = config.max_retries {
            builder = builder.max_retries(retries);
        }
        let client = builder
            .build()
            .map_err(|error| LlmError::Auth(error.to_string()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| LlmError::Network(error.to_string()))?;
        Ok(Self {
            client,
            model: config.model,
            effort: config.effort,
            runtime: std::sync::Arc::new(runtime),
        })
    }
}

impl LlmProvider for Anthropic {
    fn start(&self, system: &str, tools: &[ToolSpec]) -> Box<dyn Conversation> {
        let mut params = MessageCreateParams::new(
            self.model.clone(),
            Vec::<BetaMessageParam>::new(),
            MAX_TOKENS,
        )
        .add_beta(FALLBACK_BETA)
        .fallbacks(BetaFallbacksParam::Default)
        .thinking(BetaThinkingConfigAdaptive::new().display(BetaThinkingDisplayMode::Summarized))
        .output_config(BetaOutputConfig::new().effort(self.effort.level()))
        .cache_control(BetaCacheControlEphemeral::new());
        if !system.is_empty() {
            params = params.system(system.to_string());
        }
        let mut broken = None;
        for tool in tools {
            match tool_param(tool) {
                Ok(tool) => params = params.add_tool(tool),
                Err(error) => broken = Some(error),
            }
        }
        Box::new(Chat {
            client: self.client.clone(),
            runtime: self.runtime.clone(),
            params,
            broken,
        })
    }
}

fn tool_param(tool: &ToolSpec) -> Result<BetaTool, LlmError> {
    let schema = BetaToolInputSchema::try_from(tool.schema.clone())
        .map_err(|error| LlmError::Api(format!("tool {}: {error}", tool.name)))?;
    Ok(BetaTool::new(tool.name.clone(), schema)
        .description(tool.description.clone())
        .eager_input_streaming(true))
}

struct Chat {
    client: Client,
    runtime: std::sync::Arc<Runtime>,
    params: MessageCreateParams,
    broken: Option<LlmError>,
}

impl Conversation for Chat {
    fn send(
        &mut self,
        input: Input,
        cancel: &Cancel,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<Reply, LlmError> {
        if let Some(error) = &self.broken {
            return Err(error.clone());
        }
        let message = match input {
            Input::Text(text) => Some(BetaMessageParam::user(text)),
            Input::Results(results) => Some(BetaMessageParam::user(
                results
                    .into_iter()
                    .map(|result| {
                        BetaToolResultBlockParam::new(result.id)
                            .content(result.output)
                            .is_error(result.error)
                    })
                    .collect::<Vec<_>>(),
            )),
            Input::Continue => None,
        };
        let params = match message {
            Some(message) => self.params.clone().add_message(message),
            None => self.params.clone(),
        };
        let client = self.client.clone();
        let reply = self
            .runtime
            .block_on(stream(client, params.clone(), cancel.clone(), on))?;
        let (reply, kept) = finish(reply);
        self.params = match kept {
            Some(message) => params.add_message(message),
            None => params,
        };
        Ok(reply)
    }
}

async fn stream(
    client: Client,
    params: MessageCreateParams,
    cancel: Cancel,
    on: &mut dyn FnMut(StreamEvent),
) -> Result<BetaMessage, LlmError> {
    let mut stream = tokio::select! {
        stream = client.beta().messages().create_stream(params).accumulate() => stream.map_err(call_error)?,
        () = cancelled(&cancel) => return Err(LlmError::Cancelled),
    };
    loop {
        let event = tokio::select! {
            event = stream.try_next() => event.map_err(stream_error)?,
            () = cancelled(&cancel) => return Err(LlmError::Cancelled),
        };
        let Some(event) = event else { break };
        if let Some(event) = translate(&event) {
            on(event);
        }
    }
    stream.final_message().await.map_err(stream_error)
}

fn translate(event: &BetaMessageStreamEvent) -> Option<StreamEvent> {
    match event {
        BetaMessageStreamEvent::ContentBlockDelta(delta) => match &delta.delta {
            BetaContentBlockDelta::Text(text) => Some(StreamEvent::Text(text.text.clone())),
            BetaContentBlockDelta::Thinking(thinking) => {
                Some(StreamEvent::Thinking(thinking.thinking.clone()))
            }
            _ => None,
        },
        BetaMessageStreamEvent::ContentBlockStart(start) => match &start.content_block {
            BetaContentBlockStartEventContentBlock::ToolUse(tool) => {
                Some(StreamEvent::ToolStarted(tool.name.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

async fn cancelled(cancel: &Cancel) {
    while !cancel.cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn finish(mut message: BetaMessage) -> (Reply, Option<BetaMessage>) {
    if let Some(at) = message
        .content
        .iter()
        .rposition(|block| matches!(block, BetaContentBlock::Fallback(_)))
    {
        message.content.drain(..at);
    }
    message
        .content
        .retain(|block| !matches!(block, BetaContentBlock::Text(text) if text.text.is_empty()));
    let usage = Usage {
        input: count(message.usage.input_tokens),
        output: count(message.usage.output_tokens),
        cache_read: message.usage.cache_read_input_tokens.map_or(0, count),
        cache_write: message.usage.cache_creation_input_tokens.map_or(0, count),
    };
    let stop = match &message.stop_reason {
        Some(BetaStopReason::EndTurn) | Some(BetaStopReason::StopSequence) => Stop::Done,
        Some(BetaStopReason::ToolUse) => Stop::Tools,
        Some(BetaStopReason::MaxTokens) => Stop::MaxTokens,
        Some(BetaStopReason::PauseTurn) => Stop::Paused,
        Some(BetaStopReason::Refusal) => Stop::Refused(refusal(&message)),
        Some(other) => Stop::Other(other.as_str().to_string()),
        None => Stop::Other("no stop reason".to_string()),
    };
    let calls = if stop == Stop::Tools {
        message
            .tool_uses()
            .map(|call| ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                input: call.input.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let reply = Reply {
        text: message.text(),
        stop,
        calls,
        usage,
    };
    let keep = matches!(reply.stop, Stop::Done | Stop::Tools | Stop::Paused)
        && !message.content.is_empty();
    (reply, keep.then_some(message))
}

fn refusal(message: &BetaMessage) -> Option<String> {
    match &message.stop_details {
        Some(BetaStopDetails::Refusal(details)) => details.explanation.clone().or_else(|| {
            details
                .category
                .as_ref()
                .map(|category| category.as_str().to_string())
        }),
        _ => None,
    }
}

fn count(tokens: i64) -> u64 {
    u64::try_from(tokens).unwrap_or(0)
}

fn call_error(error: CallError) -> LlmError {
    match error {
        CallError::Api(error) => api_error(error.kind(), error.to_string()),
        CallError::Timeout(error) => LlmError::Network(error.to_string()),
        other => LlmError::Network(other.to_string()),
    }
}

fn stream_error(error: StreamError) -> LlmError {
    match &error {
        StreamError::Event(event) => api_error(event.kind(), error.to_string()),
        _ => LlmError::Network(error.to_string()),
    }
}

fn api_error(kind: ApiErrorKind, message: String) -> LlmError {
    match kind {
        ApiErrorKind::Authentication | ApiErrorKind::PermissionDenied => LlmError::Auth(message),
        ApiErrorKind::RateLimit => LlmError::RateLimited(message),
        ApiErrorKind::Overloaded | ApiErrorKind::ServiceUnavailable => {
            LlmError::Overloaded(message)
        }
        _ => LlmError::Api(message),
    }
}
