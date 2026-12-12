//! ApCoreAgentExecutor — bridges the apcore execution pipeline to A2A tasks.
//!
//! Wraps a real `apcore::executor::Executor` and exposes single-shot
//! (`call`) and streaming (`stream_channel`) execution. Each invocation runs
//! inside an apcore `Context` carrying a per-task `CancelToken` (A2A
//! `tasks/cancel`) and a `global_deadline` derived from `execution_timeout`
//! (bounds both the single-shot and streaming paths).

use std::any::TypeId;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apcore::builtin_steps::BuiltinPostValidationPolicy;
use apcore::cancel::CancelToken;
use apcore::capability::{AccessHint, CapabilityQuery};
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::executor::{validate_against_schema, Executor as ApcoreExecutor};
use apcore::{
    BuiltinACLCheck, BuiltinApprovalGate, BuiltinCallChainGuard, BuiltinContextCreation,
    BuiltinExecute, BuiltinInputValidation, BuiltinMiddlewareAfter, BuiltinMiddlewareBefore,
    BuiltinModuleLookup, BuiltinOutputValidation, BuiltinReturnResult, ExecutionStrategy,
    PipelineTrace,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tracing::{info_span, Instrument, Span};

use crate::a2a::adapters::parts::PartConverter;
use crate::a2a::artifacts::{link_fields, ArtifactLinkPolicy};
use crate::a2a::types::Artifact;

/// The protocol sentinel for an unauthenticated caller.
const EXTERNAL_CALLER: &str = "@external";

fn invocation_span(module_id: &str, ctx: &Context<Value>, operation: &'static str) -> Span {
    info_span!(
        target: "apcore_kit::a2a::invocation",
        "a2a.invoke",
        module_id,
        trace_id = %ctx.trace_id,
        operation,
    )
}

/// Executes A2A tasks by delegating to an apcore [`ApcoreExecutor`].
pub struct ApCoreAgentExecutor {
    executor: Arc<ApcoreExecutor>,
    part_converter: PartConverter,
    execution_timeout_secs: u64,
    /// Whether a governance refusal forwards apcore's own reason instead of the
    /// fixed per-class string (srs FR-ERR-011). Default off.
    disclose_refusal_reason: bool,
    artifact_links: Option<ArtifactLinkPolicy>,
}

fn governed_unary_steps() -> [(TypeId, &'static str); 7] {
    [
        (TypeId::of::<BuiltinContextCreation>(), "context_creation"),
        (TypeId::of::<BuiltinModuleLookup>(), "module_lookup"),
        (TypeId::of::<BuiltinACLCheck>(), "acl_check"),
        (TypeId::of::<BuiltinApprovalGate>(), "approval_gate"),
        (TypeId::of::<BuiltinExecute>(), "execute"),
        (TypeId::of::<BuiltinOutputValidation>(), "output_validation"),
        (TypeId::of::<BuiltinReturnResult>(), "return_result"),
    ]
}

fn trusted_output_strategy(strategy: &ExecutionStrategy) -> bool {
    // Custom steps have mutable pipeline state and can replace the selected
    // module or output. A strategy may include other Core steps around the
    // required governance and output steps.
    let optional = [
        TypeId::of::<BuiltinCallChainGuard>(),
        TypeId::of::<BuiltinMiddlewareBefore>(),
        TypeId::of::<BuiltinInputValidation>(),
        TypeId::of::<BuiltinPostValidationPolicy>(),
        TypeId::of::<BuiltinMiddlewareAfter>(),
    ];
    let mut required = governed_unary_steps().into_iter().peekable();
    for step in strategy.steps() {
        let step_type = step.as_ref().type_id();
        if required
            .peek()
            .is_some_and(|(expected, _)| *expected == step_type)
        {
            required.next();
        } else if !optional.contains(&step_type) {
            return false;
        }
    }
    required.peek().is_none()
}

fn validated_output(trace: &PipelineTrace) -> bool {
    let Some(attempt_start) = trace
        .steps
        .iter()
        .rposition(|step| step.name == "context_creation")
    else {
        return false;
    };
    let mut completed = trace.steps[attempt_start..]
        .iter()
        .filter(|step| {
            !step.skipped
                && step.skip_reason.is_none()
                && step.result.action == "continue"
                && step.result.explanation.is_none()
        })
        .map(|step| step.name.as_str());
    trace.success
        && governed_unary_steps()
            .into_iter()
            .all(|(_, required)| completed.any(|step| step == required))
}

impl ApCoreAgentExecutor {
    pub fn new(
        executor: Arc<ApcoreExecutor>,
        part_converter: PartConverter,
        execution_timeout_secs: u64,
    ) -> Self {
        Self {
            executor,
            part_converter,
            execution_timeout_secs,
            disclose_refusal_reason: false,
            artifact_links: None,
        }
    }

    /// Forward apcore's own reason for a governance refusal (srs FR-ERR-011).
    ///
    /// Off by default. A server whose callers are its own agents wants the
    /// reason — it is what the apcore MCP binding reports today; a server facing
    /// untrusted callers keeps the default. The refusal's *class* is conveyed
    /// either way; only the detail moves.
    #[must_use]
    pub fn with_disclose_refusal_reason(mut self, disclose: bool) -> Self {
        self.disclose_refusal_reason = disclose;
        self
    }

    pub fn disclose_refusal_reason(&self) -> bool {
        self.disclose_refusal_reason
    }

    /// Project authorized hosted artifact links on finalized unary task results.
    #[must_use]
    pub fn with_artifact_links(mut self, policy: ArtifactLinkPolicy) -> Self {
        self.artifact_links = Some(policy);
        self
    }

    pub fn part_converter(&self) -> &PartConverter {
        &self.part_converter
    }

    pub(crate) fn execution_timeout(&self) -> Duration {
        Duration::from_secs(self.execution_timeout_secs)
    }

    /// List the skills this executor exposes for a card.
    ///
    /// Uses Core's visibility contract for both governed and compatibility
    /// assembly, so the card follows the same Authorizer or built-in gate that
    /// protects the call path.
    pub(crate) fn card_skills(
        &self,
        identity: Option<&Identity>,
        public_card: bool,
    ) -> HashSet<String> {
        let context = self.acl_context(identity.cloned());
        let mut query = CapabilityQuery {
            limit: 100,
            ..Default::default()
        };
        let mut visible = HashSet::new();
        loop {
            let Ok(page) = self.executor.list_callable(Some(&context), query.clone()) else {
                return HashSet::new();
            };
            visible.extend(page.items.into_iter().filter_map(|skill| {
                (!public_card || skill.access_hint == AccessHint::Allowed).then_some(skill.module_id)
            }));
            let Some(cursor) = page.next_cursor else {
                return visible;
            };
            query.cursor = Some(cursor);
        }
    }

    /// Check current scoped access using the Core pipeline's silent discovery gate.
    pub(crate) fn scoped_skill_visible(&self, skill_id: &str, identity: &Identity) -> bool {
        let ctx = self.acl_context(Some(identity.clone()));
        self.executor
            .get_callable_definition(skill_id, None, Some(&ctx))
            .is_some()
    }

    /// Build an apcore `Context` carrying the authenticated identity, the
    /// cancel token and a global deadline (`now + execution_timeout`, fractional
    /// seconds since UNIX epoch per the apcore Rust contract).
    ///
    /// `caller_id` is deliberately left unset. It is **not** the authenticated
    /// principal: apcore defines it as the *calling module* in a nested call
    /// chain, managed exclusively by `Context::child` (apcore `context.rs`,
    /// `Context::create` doc — "top-level Contexts always have
    /// `caller_id = None`"). `BuiltinContextCreation` derives the child context
    /// for every call, and `Context::child` sets `caller_id` from
    /// `call_chain.last()`, which is empty on a top-level call — so an inbound
    /// A2A request reaches `BuiltinACLCheck` with `caller_id = None`, and
    /// `ACL::check` maps that to `@external`. That is the correct
    /// representation of "this call came from outside", not a limitation:
    /// `callers: ["@external"]` is how an operator denies external access, and
    /// it has to keep matching an authenticated request or the rule silently
    /// stops covering the traffic it was written for.
    ///
    /// The authenticated principal travels in `identity`, which `child()`
    /// clones through unchanged and `BuiltinACLCheck` passes to `ACL::check` as
    /// `Some(&ctx.context)`. Principal-based rules are therefore expressed with
    /// `@system` (matched against `identity.identity_type`) or with the
    /// `identity_types` / `roles` condition handlers — all of which do reach
    /// the ACL. See the same note in
    /// [`server::handlers::acl_filtered_card`](crate::a2a::server::handlers).
    ///
    /// What *is* a real consequence: the audit trail's caller dimension, the
    /// circuit breaker's per-caller key and the obs/otel caller attribute
    /// record `@external` for every inbound request, because they read
    /// `caller_id` rather than `identity`.
    fn build_context(
        &self,
        identity: Option<Identity>,
        cancel_token: CancelToken,
    ) -> Context<Value> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let deadline = now + self.execution_timeout_secs as f64;
        Context::builder()
            .identity(identity)
            .cancel_token(Some(cancel_token))
            .services(Value::Null)
            .global_deadline(Some(deadline))
            .build()
    }

    /// Build the base `Context` an out-of-pipeline ACL decision (the Agent Card
    /// filter) must be evaluated against.
    ///
    /// Discovery and enforcement have to reach the same verdict, or the card
    /// advertises skills every call refuses, or hides skills the caller can
    /// invoke. Rather than guess at the pipeline's behaviour, this reproduces
    /// the two things apcore's `BuiltinContextCreation` does to a top-level
    /// context before `BuiltinACLCheck` reads it:
    ///
    /// 1. defaults a missing `caller_id` to `@external`, the ACL's own
    ///    sentinel for a null `caller_id` — `identity` itself is left
    ///    untouched (apcore >= 0.31, `PROTOCOL_SPEC` decision D-103: "a null
    ///    `identity` stays null", no synthetic `@external` principal — apcore
    ///    0.30 and earlier manufactured one on the Rust side only, which this
    ///    method used to mirror; apcore-python and apcore-typescript never
    ///    did, and the Rust behaviour was the bug, not the contract);
    /// 2. replaces the context with `Context::child(module_id)`.
    ///
    /// Step 1 is applied here; step 2 is per-skill, so the caller applies
    /// `.child(skill_id)` to this base context and checks the ACL against the
    /// result — see `server::handlers::acl_filtered_card`. (Through apcore
    /// 0.26 step 2 lived in `BuiltinCallChainGuard`; 0.27 moved it into the
    /// non-removable `context_creation` step so the `testing` and `minimal`
    /// presets derive it too. The derivation itself is unchanged, so what this
    /// method reproduces is the same under both.)
    ///
    /// The context itself matters as much as the principal: passing `None`
    /// makes apcore's `check_conditions` return `false` unconditionally, so
    /// every rule carrying a `conditions:` block was inert on the card path
    /// while it stayed live on the call path, and `@system` (which reads
    /// `ctx.identity`) could never match.
    pub fn acl_context(&self, identity: Option<Identity>) -> Context<Value> {
        let mut ctx = self.build_context(identity, CancelToken::new());
        if ctx.caller_id.is_none() {
            ctx.caller_id = Some(EXTERNAL_CALLER.to_string());
        }
        ctx
    }

    /// Single-shot execution (`message/send`). Returns the raw apcore output.
    ///
    /// In addition to the cooperative `global_deadline` carried on the context,
    /// a hard host-side timeout (`execution_timeout_secs`) bounds the call so a
    /// non-cooperative module cannot block indefinitely. On elapse a
    /// `ModuleTimeout` error is returned (surfaced as a failed "Execution timed
    /// out" status, matching Python/TS).
    //
    // `clippy::result_large_err` (184 bytes) fires on apcore's `ModuleError`,
    // not on anything this crate declares — the type is byte-identical in
    // apcore 0.27 and 0.28, and the lint only began flagging it in clippy 1.98.
    // Boxing it is the lint's suggested fix and the wrong one here: this method
    // forwards `apcore::Executor::call`, whose signature is
    // `Result<Value, ModuleError>`, so a `Box` would make every caller unwrap an
    // indirection apcore does not have, to move an allocation onto an error path
    // that is already the slow one. Allowed at the one site rather than raised
    // repo-wide in `clippy.toml`, so a genuinely oversized error of our own
    // still trips it.
    #[allow(clippy::result_large_err)]
    pub async fn call(
        &self,
        module_id: &str,
        inputs: Value,
        identity: Option<Identity>,
        cancel_token: CancelToken,
    ) -> Result<Value, ModuleError> {
        let ctx = self.build_context(identity, cancel_token.clone());
        let fut = self.executor.call(module_id, inputs, Some(&ctx), None);
        self.bounded_call(&cancel_token, fut)
            .instrument(invocation_span(module_id, &ctx, "call"))
            .await
    }

    #[allow(clippy::result_large_err)] // preserves the Core error from the call
    async fn bounded_call<T>(
        &self,
        cancel_token: &CancelToken,
        call: impl Future<Output = Result<T, ModuleError>>,
    ) -> Result<T, ModuleError> {
        match tokio::time::timeout(self.execution_timeout(), call).await {
            Ok(result) => result,
            Err(_) => {
                cancel_token.cancel();
                Err(ModuleError::new(
                    ErrorCode::ModuleTimeout,
                    "Execution timed out",
                ))
            }
        }
    }

    #[allow(clippy::result_large_err)]
    pub(crate) async fn call_artifact(
        &self,
        module_id: &str,
        inputs: Value,
        identity: Option<Identity>,
        cancel_token: CancelToken,
        task_id: &str,
    ) -> Result<Artifact, ModuleError> {
        let declaration = match (&self.artifact_links, identity.as_ref()) {
            (Some(policy), Some(identity))
                if !identity.id().is_empty()
                    && trusted_output_strategy(self.executor.strategy()) =>
            {
                self.executor
                    .registry()
                    .capture_output_declaration(module_id)
                    .and_then(|declaration| {
                        let fields = link_fields(declaration.schema());
                        (!fields.is_empty()).then_some((policy, identity, declaration, fields))
                    })
            }
            _ => None,
        };
        let Some((policy, caller, declaration, fields)) = declaration else {
            let output = self.call(module_id, inputs, identity, cancel_token).await?;
            return Ok(self.part_converter.output_to_parts(&output, task_id));
        };

        let deadline = tokio::time::Instant::now() + self.execution_timeout();
        let ctx = self.build_context(Some(caller.clone()), cancel_token.clone());
        let call = self
            .executor
            .call_with_trace(module_id, inputs, Some(&ctx), None, None);
        let (output, trace) = self
            .bounded_call(&cancel_token, call)
            .instrument(invocation_span(module_id, &ctx, "artifact"))
            .await?;
        let mut artifact = self.part_converter.output_to_parts(&output, task_id);
        if let Some(data) = output.as_object() {
            if validated_output(&trace)
                && !declaration.is_streaming()
                && validate_against_schema(&output, declaration.schema(), "Output").is_ok()
                && declaration.is_current()
            {
                let resolve = policy.resolve_parts(data, &fields, caller);
                let parts = tokio::select! {
                    biased;
                    () = cancel_token.cancelled() => Vec::new(),
                    result = tokio::time::timeout_at(deadline, resolve) => result.unwrap_or_default(),
                };
                if !parts.is_empty() && declaration.is_current() && !cancel_token.is_cancelled() {
                    artifact.parts.extend(parts);
                }
            }
        }
        Ok(artifact)
    }

    /// Streaming execution (`message/stream`). Spawns a task that drives the
    /// apcore stream and forwards each chunk result over a channel. Returns a
    /// `ReceiverStream` of raw apcore chunk results.
    ///
    /// A background task is used because `Executor::stream` borrows `&self`; by
    /// moving an `Arc<Executor>` clone into the task the returned stream is
    /// fully owned (`'static`).
    pub fn stream_channel(
        &self,
        module_id: String,
        inputs: Value,
        identity: Option<Identity>,
        cancel_token: CancelToken,
    ) -> ReceiverStream<Result<Value, ModuleError>> {
        let executor = self.executor.clone();
        let ctx = self.build_context(identity, cancel_token.clone());
        let (tx, rx) = mpsc::channel::<Result<Value, ModuleError>>(17);
        let timeout_slot = tx.clone().try_reserve_owned().ok();
        let timeout = self.execution_timeout();
        let span = invocation_span(&module_id, &ctx, "stream");

        tokio::spawn(async move {
            // A hard host-side timeout bounds the *entire* stream lifetime, in
            // addition to the cooperative `global_deadline`. (Limitation: this is
            // a total budget for the whole stream, not a per-chunk idle timeout;
            // a per-chunk timeout would require re-arming on each chunk.)
            let drive = async {
                let mut stream = executor.stream(&module_id, inputs, Some(&ctx), None);
                while let Some(item) = stream.next().await {
                    let is_err = item.is_err();
                    if tx.send(item).await.is_err() || is_err {
                        // Receiver dropped, or the stream errored (apcore ends the
                        // stream after an error). Stop forwarding.
                        break;
                    }
                }
            };
            tokio::select! {
                biased;
                _ = tx.closed() => cancel_token.cancel(),
                result = tokio::time::timeout(timeout, drive) => {
                    if result.is_err() {
                        cancel_token.cancel();
                        if let Some(slot) = timeout_slot {
                            slot.send(Err(ModuleError::new(ErrorCode::ModuleTimeout, "Execution timed out")));
                        }
                    }
                }
            }
        }.instrument(span));

        ReceiverStream::new(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use apcore::registry::registry::Registry;

    use crate::a2a::adapters::schema::SchemaConverter;

    fn agent_executor() -> ApCoreAgentExecutor {
        let executor = ApcoreExecutor::new_default(Arc::new(Registry::new()));
        ApCoreAgentExecutor::new(
            Arc::new(executor),
            PartConverter::new(SchemaConverter::new()),
            30,
        )
    }

    fn principal() -> Identity {
        Identity::new(
            "u1".to_string(),
            "test".to_string(),
            vec!["admin".to_string()],
            HashMap::new(),
        )
    }

    #[test]
    fn build_context_leaves_caller_id_unset_and_carries_the_principal_in_identity() {
        // apcore's contract: `caller_id` is the calling MODULE in a nested call
        // chain, managed exclusively by `Context::child` — "top-level Contexts
        // always have `caller_id = None`" (apcore `Context::create` doc). The
        // authenticated principal travels in `identity`, which is what the ACL
        // reads through `@system` and the `identity_types` / `roles` handlers.
        let ctx = agent_executor().build_context(Some(principal()), CancelToken::new());

        assert!(
            ctx.caller_id.is_none(),
            "a top-level context must not name a caller"
        );
        assert_eq!(ctx.identity.as_ref().map(Identity::id), Some("u1"));
        assert!(ctx.global_deadline.is_some());
    }

    #[test]
    fn acl_context_child_reaches_external_while_keeping_the_real_identity() {
        // What `BuiltinContextCreation` hands to `BuiltinACLCheck`, reproduced
        // for the Agent Card filter. Threading the principal into `caller_id`
        // would be inert — `child()` overwrites it from `call_chain.last()`,
        // which is empty at top level — so an authenticated request is checked
        // as `@external` on BOTH surfaces. That is what keeps a
        // `callers: ["@external"] … deny` rule covering authenticated traffic.
        let base = agent_executor().acl_context(Some(principal()));
        assert_eq!(base.caller_id.as_deref(), Some(EXTERNAL_CALLER));
        assert_eq!(base.identity.as_ref().map(Identity::id), Some("u1"));

        let ctx = base.child("test.echo");
        assert!(
            ctx.caller_id.is_none(),
            "child() re-derives caller_id from an empty call_chain"
        );
        assert_eq!(
            ctx.identity.as_ref().map(Identity::id),
            Some("u1"),
            "the principal must survive child() — it is how the ACL discriminates callers"
        );
        assert_eq!(
            ctx.identity.as_ref().map(Identity::identity_type),
            Some("test")
        );
    }

    #[test]
    fn acl_context_defaults_caller_id_but_leaves_identity_null_for_an_anonymous_caller() {
        // apcore >= 0.31, D-103: a null `identity` stays null — no synthetic
        // `@external` principal. Only `caller_id` gets the ACL's sentinel
        // default, matching apcore's own `BuiltinContextCreation` exactly, so
        // this out-of-pipeline check agrees with the real enforcement path.
        let ctx = agent_executor().acl_context(None);
        assert_eq!(ctx.caller_id.as_deref(), Some(EXTERNAL_CALLER));
        assert!(
            ctx.identity.is_none(),
            "identity must stay null, not be synthesized"
        );
    }

    #[test]
    fn artifact_trace_checks_the_final_attempts_governance_steps() {
        let steps: Vec<_> = governed_unary_steps()
            .into_iter()
            .map(|(_, name)| apcore::StepTrace {
                name: name.to_owned(),
                duration_ms: 0.0,
                result: apcore::StepResult::default(),
                skipped: false,
                decision_point: false,
                skip_reason: None,
            })
            .collect();
        let mut trace = PipelineTrace::new("example.download".to_owned(), "standard".to_owned());
        trace.success = true;
        trace.steps.clone_from(&steps);
        assert!(validated_output(&trace));

        trace.steps.extend(steps);
        let final_acl = trace
            .steps
            .iter_mut()
            .rev()
            .find(|step| step.name == "acl_check")
            .unwrap();
        final_acl.skipped = true;
        final_acl.skip_reason = Some("no_match".to_owned());
        assert!(!validated_output(&trace));
    }
}
