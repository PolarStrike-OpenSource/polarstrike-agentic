<!-- description: Write tools with typed input, derive their schema, set a timeout, and return errors the model can act on. -->
<!-- tags: polarstrike-agentic, Tools -->

# Build tools

A tool is something the model may ask your code to do. There are three ways to write one. Start with the first that fits.

| Use | When |
| --- | --- |
| `TypedTool` | The tool is one async function |
| The `Tool` trait | The tool holds state, such as a database pool, or decides its own permissions |
| `.typed_tool(...)` on the builder | A read-only helper in a small program, with no schema |

> [!WARNING]
> A tool made with `.typed_tool(...)` is always read-only, and you cannot change that afterwards. If its function moves money, nothing asks for permission and nothing stops a second call. For a tool that changes something, use `TypedTool::from_handler(...).effectful()`.

## Derive the schema

With the `schema` feature, the input schema comes from your type, so the two cannot drift apart. Add `schemars` 0.8 to your project.

**A tool whose schema is its type**

```rust,ignore
use schemars::JsonSchema;

#[derive(Deserialize, JsonSchema)]
struct OrderQuery {
    /// The order number, such as A-1001.
    order_id: String,
}

let order_status = TypedTool::derived(
    "order_status",
    "order_status {\"order_id\": \"<id>\"} returns where the order is",
    |query: OrderQuery, _invocation| async move {
        Ok(json!({ "order_id": query.order_id, "status": "in transit" }))
    },
);
```

Without the feature, pass the schema yourself with `TypedTool::new`, or leave it out with `TypedTool::from_handler`.

Who reads the schema? Only models that use [native function calling](../models/providers.md#use-native-function-calling). All others read the one-line description, so write that line as if it were the only thing the model knows: what to send, and what comes back.

## Write a tool with state

**A tool that holds a connection**

```rust,ignore
use polarstrike_agentic::tool::tool_async_trait;

struct OrderStatus {
    orders: Orders, // your database pool or client
}

#[tool_async_trait]
impl Tool for OrderStatus {
    fn name(&self) -> &str {
        "order_status"
    }

    fn catalog_line(&self) -> String {
        "order_status {\"order_id\": \"<id>\"} returns where the order is".into()
    }

    fn required_permissions(&self) -> Vec<&str> {
        vec!["orders:read"]
    }

    async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError> {
        let order_id = input
            .get("order_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::invalid_input("`order_id` must be text"))?;
        let realm = context
            .realm()
            .ok_or_else(|| ToolError::msg("this run has no realm"))?;
        self.orders
            .find(realm, order_id)
            .await
            .ok_or_else(|| ToolError::invalid_input("there is no order with that id"))
    }
}
```

The two arguments come from different places. The model wrote `input`, so check it. You created `context`, so trust it.

> [!WARNING]
> Take the customer, workspace or user from `context`, never from `input`. A model can write any name it likes into the input.

A typed tool gets the same information in its second argument: `invocation.realm()`, `invocation.principal()` and `invocation.run_id()`.

## Return useful errors

The model reads your error and decides what to do next. Say what was wrong and what would be right.

| Return | When | May the same call run again? |
| --- | --- | --- |
| `ToolError::invalid_input("...")` | The input was wrong and nothing happened | Yes |
| `ToolError::msg("...").retryable()` | It failed and you know nothing happened | Yes |
| `ToolError::msg("...")` | It failed and something may have happened | Not for a tool with an effect |

Do not put internal details in the text. It goes to the model, and the model may repeat it.

A typed tool writes the first kind for you. If the model leaves a field out, it reads ``invalid input for `order_status`: missing field `order_id` `` and can send the call again.

## When a tool panics

A tool runs on input that a model wrote, so sooner or later it gets something you did not expect. If your function panics, the run does not go down with it. The model reads that the tool failed, and the run continues.

The call counts as "something may have happened". A tool with an effect is therefore not called again with the same input. The panic message is cleaned of secrets and shortened before the model sees it, and your logs still show the full panic.

A program built with `panic = "abort"` ends anyway, because there is nothing to catch.

## Set a timeout

A tool has 30 seconds. Change it where the tool is created:

```rust,ignore
#[derive(Deserialize)]
struct ReportQuery {
    month: String,
}

let report = TypedTool::from_handler(
    "sales_report",
    "sales_report {\"month\": \"<YYYY-MM>\"} returns the totals of a month",
    |query: ReportQuery, _invocation| async move {
        Ok(json!({ "month": query.month, "total": 1200 }))
    },
)
.with_timeout(Duration::from_secs(90));
```

A call that runs out of time is reported to the model as an error. The run continues.

## Keep results small

Each result is cut at 2,000 bytes by default, with a marker that says so. Return the fields the model needs, not the whole row. If a tool has to return more, raise the limit for the run with `Bounds::with_tool_result_cap_bytes`.

## Register several tools

```rust,ignore
let registry = ToolRegistry::new()
    .register(order_status)
    .register(report);

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .registry(registry)
    .ask("How did November go, and where is order A-1001?")
    .await;
```

A model can ask for several tools in one reply, and the `Runner` runs them at the same time. Write tools so that this is safe.

## Catch a tool called by its own name

Small local models sometimes send `{"action":"grep"}` when they should use your `run_command` tool. You can name the words one tool should answer for:

```rust,ignore
let registry = ToolRegistry::new()
    .register(order_status)
    .with_fallback(run_command, ["grep", "find"]);
```

The tool receives the word the model used as `input.tool`. Only the words you list are accepted, and every other check still applies.

To see every name a run can reach, print `registry.dispatchable_names()`. It is the whole answer to the question "what can this run do?", so it also belongs in a test.

## Test a tool

Call it the way the runner does. The checks run as well, so the test covers your permissions too:

```rust,ignore
let registry = ToolRegistry::new().register(order_status);
let caller = Caller::new("test-1").with_permissions(["orders:read"]);

let found = registry
    .dispatch("order_status", &json!({ "order_id": "A-1001" }), &caller)
    .await?;
println!("{found}");

// Someone without the permission is refused.
let stranger = Caller::new("test-2");
let refused = registry
    .dispatch("order_status", &json!({ "order_id": "A-1001" }), &stranger)
    .await;
println!("{}", refused.is_err());
```

## Next steps

* [Control what a tool may do](../security/permissions-and-effects.md)
* [Use tools from an MCP server](mcp.md)
* [Delegate to a specialist](delegation.md)
