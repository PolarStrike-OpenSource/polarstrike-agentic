//! Tools whose input is a type of your own.
//!
//! The input of the model is read into your type before your function runs. If it does not fit,
//! the model gets an error that says what is wrong.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::tool::{Idempotency, Invocation, Safety, Tool, ToolContext, ToolError};

type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, ToolError>> + Send>>;

/// A tool made from a function and a type for its input.
///
/// The function receives the input and an [`Invocation`]. Read the customer and the permissions
/// from the second one, because the first was written by the model.
///
/// ```
/// use polarstrike_agentic::tool::ToolRegistry;
/// use polarstrike_agentic::tool::typed::TypedTool;
/// use serde::Deserialize;
/// use serde_json::json;
///
/// #[derive(Deserialize)]
/// struct Refund {
///     order_id: String,
///     cents: u64,
/// }
///
/// let refund = TypedTool::new(
///     "refund",
///     "refund {\"order_id\": \"<id>\", \"cents\": <amount>} -> issues a refund",
///     json!({
///         "type": "object",
///         "properties": { "order_id": { "type": "string" }, "cents": { "type": "integer" } },
///         "required": ["order_id", "cents"]
///     }),
///     |input: Refund, _invocation| async move {
///         Ok(json!({ "order": input.order_id, "refunded_cents": input.cents }))
///     },
/// )
/// // It moves money. The registry has to allow that, it happens at most once per run,
/// // and only for a caller with the permission.
/// .effectful()
/// .requiring(["refunds:write"]);
///
/// let registry = ToolRegistry::new().allow_effectful().register(refund);
/// ```
pub struct TypedTool<I> {
    name: String,
    catalog: String,
    parameters: Value,
    safety: Safety,
    idempotency: Option<Idempotency>,
    permissions: Vec<String>,
    timeout: Duration,
    handler: Arc<dyn Fn(I, Invocation) -> ToolFuture + Send + Sync>,
}

impl<I> std::fmt::Debug for TypedTool<I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedTool")
            .field("name", &self.name)
            .field("safety", &self.safety)
            .field("permissions", &self.permissions)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<I: DeserializeOwned + Send + 'static> TypedTool<I> {
    /// Creates a tool without a JSON Schema. The model sees only the line in `catalog`.
    ///
    /// This is enough for the default protocol. Function calling uses the schema, so create the
    /// tool with [`new`](Self::new) or `derived` for it.
    #[must_use]
    pub fn from_handler<F, Fut>(
        name: impl Into<String>,
        catalog: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
    {
        Self::new(
            name,
            catalog,
            serde_json::json!({ "type": "object", "additionalProperties": true }),
            handler,
        )
    }

    /// Creates a tool with a JSON Schema that you write yourself. Function calling shows it to
    /// the model.
    pub fn new<F, Fut>(
        name: impl Into<String>,
        catalog: impl Into<String>,
        parameters: Value,
        handler: F,
    ) -> Self
    where
        F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
    {
        Self {
            name: name.into(),
            catalog: catalog.into(),
            parameters,
            safety: Safety::ReadOnly,
            idempotency: None,
            permissions: Vec::new(),
            timeout: Duration::from_secs(30),
            handler: Arc::new(move |input, invocation| Box::pin(handler(input, invocation))),
        }
    }

    /// Says that the tool changes something. It then needs a registry that allows effects, and
    /// the same call runs once per run.
    #[must_use]
    pub fn effectful(mut self) -> Self {
        self.safety = Safety::Effectful;
        self
    }

    /// Sets the permissions the caller needs.
    #[must_use]
    pub fn requiring<It, S>(mut self, permissions: It) -> Self
    where
        It: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.permissions = permissions.into_iter().map(Into::into).collect();
        self
    }

    /// Changes whether the same call may run twice in a run.
    #[must_use]
    pub fn with_idempotency(mut self, idempotency: Idempotency) -> Self {
        self.idempotency = Some(idempotency);
        self
    }

    /// Changes how long a call may take. The default is 30 seconds.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[cfg(feature = "schema")]
impl<I: DeserializeOwned + schemars::JsonSchema + Send + 'static> TypedTool<I> {
    /// Creates a tool whose JSON Schema comes from the type of the input, so the two always
    /// match. Your type needs `#[derive(JsonSchema)]`.
    ///
    /// Needs the feature `schema`.
    pub fn derived<F, Fut>(name: impl Into<String>, catalog: impl Into<String>, handler: F) -> Self
    where
        F: Fn(I, Invocation) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, ToolError>> + Send + 'static,
    {
        let schema = schemars::schema_for!(I);
        let parameters = serde_json::to_value(schema)
            .unwrap_or_else(|_| serde_json::json!({ "type": "object" }));
        Self::new(name, catalog, parameters, handler)
    }
}

#[async_trait]
impl<I: DeserializeOwned + Send + 'static> Tool for TypedTool<I> {
    fn name(&self) -> &str {
        &self.name
    }

    fn catalog_line(&self) -> String {
        self.catalog.clone()
    }

    fn safety(&self) -> Safety {
        self.safety
    }

    fn required_permissions(&self) -> Vec<&str> {
        self.permissions.iter().map(String::as_str).collect()
    }

    fn idempotency(&self) -> Idempotency {
        self.idempotency.unwrap_or(match self.safety {
            Safety::ReadOnly => Idempotency::Repeatable,
            Safety::Effectful => Idempotency::Once,
        })
    }

    fn timeout(&self) -> Duration {
        self.timeout
    }

    fn parameters(&self) -> Value {
        self.parameters.clone()
    }

    async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError> {
        // A shape the model got wrong is a failure BEFORE any effect, so it is typed
        // InvalidInput: the registry must not burn an Idempotency::Once slot on it, or the
        // corrected retry would be refused as a repeat of a call that never ran.
        let typed: I = serde_json::from_value(input.clone()).map_err(|error| {
            ToolError::invalid_input(format!("invalid input for `{}`: {error}", self.name))
        })?;
        (self.handler)(typed, context.to_invocation()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Caller, ToolRegistry};
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Deserialize)]
    struct DoubleInput {
        k: i64,
    }

    fn double() -> TypedTool<DoubleInput> {
        TypedTool::new(
            "double",
            "double {\"k\": <n>} → twice the number",
            json!({ "type": "object", "properties": { "k": { "type": "integer" } }, "required": ["k"] }),
            |input: DoubleInput, _invocation| async move { Ok(json!({ "doubled": input.k * 2 })) },
        )
    }

    #[tokio::test]
    async fn typed_tools_validate_then_run_with_real_types() {
        let registry = ToolRegistry::new().register(double());
        let caller = Caller::new("run-t");

        let out = registry
            .dispatch("double", &json!({ "k": 21 }), &caller)
            .await
            .unwrap();
        assert_eq!(out, json!({ "doubled": 42 }));

        // A malformed shape becomes an actionable model-facing error, not a crash.
        let err = registry
            .dispatch("double", &json!({ "k": "not a number" }), &caller)
            .await
            .unwrap_err();
        assert!(err.0.contains("invalid input for `double`"));
    }

    #[tokio::test]
    async fn a_typed_handler_receives_the_callers_authority() {
        let tool = TypedTool::new(
            "whoami",
            "whoami {} → the caller",
            json!({ "type": "object" }),
            |_input: serde_json::Map<String, Value>, invocation| async move {
                Ok(json!({
                    "realm": invocation.realm(),
                    "principal": invocation.principal(),
                    "run_id": invocation.run_id(),
                    "tool": invocation.tool,
                    "key_len": invocation.idempotency_key.len(),
                    "may_write": invocation.has_permission("cases:write"),
                }))
            },
        );
        let registry = ToolRegistry::new().register(tool);
        let caller = Caller::new("run-w")
            .with_realm("acme")
            .with_principal("user:dana")
            .with_permissions(["cases:write"]);
        let out = registry
            .dispatch("whoami", &json!({}), &caller)
            .await
            .unwrap();
        assert_eq!(out["realm"], json!("acme"));
        assert_eq!(out["principal"], json!("user:dana"));
        assert_eq!(out["run_id"], json!("run-w"));
        assert_eq!(out["tool"], json!("whoami"));
        assert_eq!(out["key_len"], json!(32));
        assert_eq!(out["may_write"], json!(true));
    }

    #[tokio::test]
    async fn typed_tools_declare_effects_permissions_and_repeat_policy() {
        let tool = double()
            .effectful()
            .requiring(["nodes:execute"])
            .with_timeout(Duration::from_millis(50));
        assert_eq!(tool.safety(), Safety::Effectful);
        assert_eq!(tool.required_permissions(), vec!["nodes:execute"]);
        assert_eq!(tool.idempotency(), Idempotency::Once);
        assert_eq!(tool.timeout(), Duration::from_millis(50));
        assert!(format!("{tool:?}").contains("nodes:execute"));

        // The registry enforces both the effect gate and the permission.
        let registry = ToolRegistry::new().allow_effectful().register(tool);
        let err = registry
            .dispatch("double", &json!({"k": 1}), &Caller::new("r"))
            .await
            .unwrap_err();
        assert!(err.0.contains("nodes:execute"), "{}", err.0);

        let allowed = Caller::new("r").with_permissions(["nodes:execute"]);
        assert!(
            registry
                .dispatch("double", &json!({"k": 1}), &allowed)
                .await
                .is_ok()
        );
        // Once by default for an effectful tool: the exact repeat is refused.
        let err = registry
            .dispatch("double", &json!({"k": 1}), &allowed)
            .await
            .unwrap_err();
        assert!(err.0.contains("not repeatable"), "{}", err.0);

        // …unless the author declares it repeatable.
        let repeatable = double()
            .effectful()
            .with_idempotency(Idempotency::Repeatable);
        assert_eq!(repeatable.idempotency(), Idempotency::Repeatable);
        let registry = ToolRegistry::new().allow_effectful().register(repeatable);
        let caller = Caller::new("r2");
        assert!(
            registry
                .dispatch("double", &json!({"k": 1}), &caller)
                .await
                .is_ok()
        );
        assert!(
            registry
                .dispatch("double", &json!({"k": 1}), &caller)
                .await
                .is_ok()
        );

        // A read-only typed tool is repeatable and needs nothing.
        let plain = double();
        assert_eq!(plain.safety(), Safety::ReadOnly);
        assert_eq!(plain.idempotency(), Idempotency::Repeatable);
        assert!(plain.required_permissions().is_empty());
        assert_eq!(plain.timeout(), Duration::from_secs(30));
        assert_eq!(
            plain.catalog_line(),
            "double {\"k\": <n>} → twice the number"
        );
        assert_eq!(plain.name(), "double");
    }

    #[tokio::test]
    async fn an_effectful_typed_tool_rejecting_input_does_not_burn_its_once_slot() {
        // Deserialization failure is a failure before any effect. Burning the
        // Idempotency::Once slot on it would strand the model: it could never send the
        // corrected input, because the fixed retry would be refused as a repeat.
        use crate::tool::ToolDenial;
        let tool = double().effectful().requiring(["w"]);
        let registry = ToolRegistry::new().allow_effectful().register(tool);
        let caller = Caller::new("run-iv").with_permissions(["w"]);

        let first = registry
            .dispatch("double", &json!({ "k": "nope" }), &caller)
            .await
            .unwrap_err();
        assert_eq!(*first.kind(), ToolDenial::InvalidInput);

        // The identical bad input is rejected the SAME way, not as a non-repeatable replay,
        // which would prove the slot was wrongly consumed.
        let again = registry
            .dispatch("double", &json!({ "k": "nope" }), &caller)
            .await
            .unwrap_err();
        assert_eq!(*again.kind(), ToolDenial::InvalidInput);
        assert!(!again.0.contains("not repeatable"), "{}", again.0);

        // The corrected input then runs.
        let ok = registry
            .dispatch("double", &json!({ "k": 5 }), &caller)
            .await
            .unwrap();
        assert_eq!(ok, json!({ "doubled": 10 }));
    }

    #[cfg(feature = "schema")]
    #[tokio::test]
    async fn derived_schemas_come_from_the_input_type() {
        #[derive(Deserialize, schemars::JsonSchema)]
        struct In {
            k: i64,
        }
        let tool = TypedTool::derived(
            "double",
            "double {\"k\": <n>} → twice the number",
            |input: In, _invocation| async move { Ok(json!(input.k)) },
        );
        let params = tool.parameters();
        assert!(params.get("properties").and_then(|p| p.get("k")).is_some());

        // Deriving the schema must not change what the tool DOES: the same handler still
        // runs on the deserialized input, and a shape the derived schema describes as an
        // integer is still rejected here rather than reaching the handler as garbage.
        let registry = ToolRegistry::new().register(tool);
        let caller = Caller::new("run-d");
        assert_eq!(
            registry
                .dispatch("double", &json!({ "k": 21 }), &caller)
                .await
                .unwrap(),
            json!(21)
        );
        let error = registry
            .dispatch("double", &json!({ "k": "twenty-one" }), &caller)
            .await
            .unwrap_err();
        assert!(
            error.0.contains("invalid input for `double`"),
            "{}",
            error.0
        );
    }

    #[tokio::test]
    async fn typed_tools_serve_their_schema_to_native_transports() {
        let tool = TypedTool::new(
            "double",
            "double {\"k\": <n>} → twice the number",
            json!({ "type": "object", "required": ["k"] }),
            |input: DoubleInput, _invocation| async move { Ok(json!(input.k)) },
        );
        assert_eq!(tool.parameters().get("required"), Some(&json!(["k"])));

        // The schema is served to the transport AND the same tool executes: a native
        // tool-calling model is told the shape it must send, then dispatches through the
        // very handler that shape was declared for.
        let registry = ToolRegistry::new().register(tool);
        assert_eq!(
            registry
                .dispatch("double", &json!({ "k": 7 }), &Caller::new("run-n"))
                .await
                .unwrap(),
            json!(7)
        );
        assert_eq!(
            registry.native_specs()[0]["function"]["parameters"]["required"],
            json!(["k"])
        );
    }
}
