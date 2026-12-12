<!-- description: Connect to a Model Context Protocol server, choose which of its tools a run may use, and keep the rest out of reach. -->
<!-- tags: polarstrike-agentic, MCP -->

# Use tools from an MCP server

A Model Context Protocol server offers tools over the network. You connect, look at what it offers and admit the ones you want, by name. A tool you did not admit cannot be called, even if the server offers it tomorrow.

Turn on the `mcp` feature first:

**Terminal**

```sh
cargo add polarstrike-agentic --features mcp
```

## Connect and admit tools

```rust,ignore
let transport = HttpTransport::new("https://tools.example.com/mcp", Some(token));
let client = Arc::new(McpClient::new("issues", Arc::new(transport)));

// What the server offers. Nothing can be called yet.
let offered = McpToolset::discover(client).await?;
for tool in offered.discovered() {
    println!("{}: {}", tool.name(), tool.description());
}

// What you accept.
let registry = ToolRegistry::new()
    .allow_effectful()
    .register(offered.admit("search_issues")?.read_only())
    .register(offered.admit("close_issue")?.requiring(["issues:write"]));

let outcome = AgenticBuilder::text(&provider, params, RunContext::new(&caller, &recorder))
    .registry(registry)
    .ask("Is there an open issue about the login page?")
    .await;
```

The first argument of `McpClient::new` is a label you choose. The model sees the tools as `issues__search_issues` and `issues__close_issue`, so tools from two servers never collide.

## Set the rules for each tool

A remote tool is treated as one that changes something, because the framework cannot know. Loosen that only where you know better.

| On an admitted tool | What it does |
| --- | --- |
| `.read_only()` | Says it changes nothing, so it may run again and needs no `allow_effectful()` |
| `.requiring(["..."])` | Adds the permissions a caller must hold |
| `.with_timeout(...)` | Changes the 30 second limit |

The [four checks](../security/permissions-and-effects.md) apply to remote tools as they do to your own. Results are untrusted content.

## What is refused when you admit

The name, description and schema of a tool reach the model, and the server wrote them. `admit` returns an error for:

| Error | Why |
| --- | --- |
| `UnknownTool` | The server does not offer a tool with this name |
| `HostileDescription` | The description or the schema contains a phrase that addresses the model, such as "ignore previous instructions" |
| `OversizedSchema` | The schema is too large to show to the model |
| `UnusableName` | The name contains characters that could imitate something else |

A line break in a description is removed, so one tool cannot add a second one to the list.

A server that writes about security for a living can contain such phrases for good reasons. Replace the phrases with your own using `McpClient::with_scanner`.

## Use another transport

`HttpTransport` speaks the Streamable HTTP transport and takes [your own HTTP client](../models/providers.md#bring-your-own-http-client) through `with_http_client`. For a server that runs as a local process, implement `McpTransport`. It has one method, which sends a request and returns the reply:

```rust,ignore
use polarstrike_agentic::mcp::{McpError, McpTransport, mcp_async_trait};

#[mcp_async_trait]
impl McpTransport for LocalProcess {
    async fn call(&self, request: &Value) -> Result<Value, McpError> {
        self.exchange(request)
            .await
            .map_err(|error| McpError::Transport(error.to_string()))
    }
}
```

The same trait makes a fake server for your tests.

## Next steps

* [Control what a tool may do](../security/permissions-and-effects.md)
* [Security model](../security/security-model.md)
* [Test and evaluate](../operate/evaluation.md)
