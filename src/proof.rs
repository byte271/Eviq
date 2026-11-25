//! Completion evidence: a task is done only when the configured project check has passed since
//! the last change.

use serde_json::json;

use crate::agent::{Agent, Event, Host};
use crate::tools::clip;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Evidence {
    Clear,
    NeedsCheck,
    CheckFailed,
}

impl Agent {
    pub(crate) async fn check(&self, cmd: &str, evidence: &mut Evidence, host: &mut dyn Host) -> String {
        let o = self.call("shell", json!({"command": cmd, "timeout": 300})).await;
        host.event(Event::Notice { text: format!("check: {}", o.summary) });
        *evidence = if o.error { Evidence::CheckFailed } else { Evidence::Clear };
        let status = if o.error { format!("failed:\n{}", clip(&o.content, 12_000)) } else { "passed.".into() };
        format!("[Eviq] The project check `{cmd}` {status}")
    }
}
