use super::{Ctx, Effect, Outcome, Tool, spec};
use anyhow::{Result, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

pub struct Computer;

impl Computer {
    pub fn new() -> Self {
        Self
    }
}

pub fn readiness() -> String {
    "Isolated computer control is not supported on this platform.".into()
}

impl Tool for Computer {
    fn spec(&self) -> crate::message::ToolSpec {
        spec("computer", "Isolated computer control is unavailable on this platform.", json!({"type":"object"}))
    }

    fn effect(&self, _: &Value) -> Effect {
        Effect::Exec
    }

    fn title(&self, _: &Value) -> String {
        "computer (unavailable)".into()
    }

    fn run<'a>(&'a self, _: Value, _: &'a Ctx) -> BoxFuture<'a, Result<Outcome>> {
        Box::pin(async move { bail!(readiness()) })
    }
}
