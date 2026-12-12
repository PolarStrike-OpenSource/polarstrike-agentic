<!-- description: Tools from an MCP server, allowed one by one. -->
<!-- tags: polarstrike-agentic, API -->

# MCP tools

`polarstrike_agentic::mcp`

Tools from an MCP server, which you allow one by one.

[`McpToolset::discover`](#discover) asks the server what it offers. Nothing can be called yet. Then you allow each tool by its name with [`McpToolset::admit`](#admit) and register it. A tool that the server adds tomorrow cannot be called until you change your code.

The texts of a server are cleaned and scanned before a model reads them.

```rust,ignore
let client = Arc::new(McpClient::new(
    "issues",
    Arc::new(HttpTransport::new("https://mcp.example.com/rpc", None)),
));
let toolset = McpToolset::discover(client).await?;

// This is only what the server offers. You decide what is allowed.
for spec in toolset.discovered() {
    println!("offered: {}", spec.name());
}

// Only these can be called. A tool that the server adds later cannot,
// until someone changes this list.
let registry = ToolRegistry::new()
    .register(toolset.admit("search_issues")?)
    .register(toolset.admit("read_issue")?);
```

This module needs the feature `mcp`.

| Name | What it is for |
| --- | --- |
| [`McpToolset`](#mcptoolset) | Everything a server offers, and the place where you allow some of it |
| [`McpTool`](#mcptool) | A tool of a server that you allowed |
| [`McpClient`](#mcpclient) | A connection to one MCP server |
| [`McpTransport`](#mcptransport) | The way to an MCP server |
| [`HttpTransport`](#httptransport) | The way to an MCP server over HTTP |
| [`McpToolSpec`](#mcptoolspec) | A tool that a server offers |
| [`McpError`](#mcperror) | Why something with an MCP server did not work |

## McpToolset

Everything a server offers, and the place where you allow some of it.

### discover

```rust,ignore
pub async fn discover(client: Arc<McpClient>) -> Result<McpToolset, McpError>
```

Asks the server for its tools. Nothing can be called yet.

**Errors.** Returns an [`McpError`](#mcperror) if the server does not answer properly.

### from_specs

```rust,ignore
pub fn from_specs(client: Arc<McpClient>, discovered: Vec<McpToolSpec>) -> McpToolset
```

Creates a list from tools you already know, without asking the server.

### discovered

```rust,ignore
pub fn discovered(&self) -> &[McpToolSpec]
```

Returns what the server offers.

### admit

```rust,ignore
pub fn admit(&self, name: &str) -> Result<McpTool, McpError>
```

Allows one tool by its exact name. Register the result like any other tool.

There is no function that allows all of them. Then the server would decide what your model can do.

**Errors.** Returns an [`McpError`](#mcperror) if the server does not offer the tool, if its name cannot be used, if its schema is too large, or if its description contains suspicious phrases.

## McpTool

A tool of a server that you allowed.

### read_only

```rust,ignore
pub fn read_only(self) -> McpTool
```

Says that the tool changes nothing.

Without it, the tool counts as one that changes something, because nobody here can know what it does on the server. Call it only if you are sure.

### requiring

```rust,ignore
pub fn requiring<I, S>(self, permissions: I) -> McpTool
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
```

Sets the permissions the caller needs.

### with_timeout

```rust,ignore
pub fn with_timeout(self, timeout: Duration) -> McpTool
```

Changes how long a call may take. The default is 30 seconds.

### local_name

```rust,ignore
pub fn local_name(&self) -> &str
```

Returns the name that the model uses, with your name for the server in it.

## McpClient

A connection to one MCP server.

### new

```rust,ignore
pub fn new(label: impl Into<String>, transport: Arc<dyn McpTransport>) -> McpClient
```

Creates a client. `label` is your name for the server. It becomes part of the names of its tools, so two servers can have a tool with the same name.

### with_scanner

```rust,ignore
pub fn with_scanner(self, scanner: MarkerScanner) -> McpClient
```

Changes the phrases that a description must not contain.

### label

```rust,ignore
pub fn label(&self) -> &str
```

Returns your name for the server.

### list_tools

```rust,ignore
pub async fn list_tools(&self) -> Result<Vec<McpToolSpec>, McpError>
```

Asks the server for its tools. Nothing can be called yet.

**Errors.** Returns an [`McpError`](#mcperror) if the request fails or the answer does not have the right form.

### call_tool

```rust,ignore
pub async fn call_tool(&self, name: &str, arguments: &Value) -> Result<Value, McpError>
```

Calls a tool and returns its result.

If the tool itself fails, you get an `Ok` with a field `error`, because the model can read that and try something else.

**Errors.** Returns an [`McpError`](#mcperror) if the request fails or the server refuses it.

## McpTransport

The way to an MCP server. Implement it if your server is not reached over HTTP, or for a test.

### call

```rust,ignore
async fn call(&self, request: &Value) -> Result<Value, McpError>
```

Sends one request and returns the answer.

**Errors.** Returns [`McpError::Transport`](#mcperror) if the request does not get through.

You have to write it yourself.

## HttpTransport

The way to an MCP server over HTTP.

### new

```rust,ignore
pub fn new(url: impl Into<String>, bearer: Option<String>) -> HttpTransport
```

Creates one for an address, with a token if the server needs it. The token is never printed.

### with_http_client

```rust,ignore
pub fn with_http_client(self, http: reqwest::Client) -> HttpTransport
```

Uses your own HTTP client, for example with a proxy or a private certificate authority. Its time limit replaces the one of this crate, so set one.

## McpToolSpec

A tool that a server offers. It cannot be called yet.

### name

```rust,ignore
pub fn name(&self) -> &str
```

Returns the name of the tool on the server. Pass exactly this to [`McpToolset::admit`](#admit).

### description

```rust,ignore
pub fn description(&self) -> &str
```

Returns the description, shortened and without line breaks. It is scanned only when you allow the tool.

### input_schema

```rust,ignore
pub fn input_schema(&self) -> &Value
```

Returns the JSON Schema of the input.

## McpError

Why something with an MCP server did not work.

| Case | What it means |
| --- | --- |
| `Transport(String)` | The request did not get through, or the server answered with an HTTP error. |
| `Protocol { code, message }` | The server answered with an error of the protocol. |
| `Malformed(String)` | The answer does not have the form of the protocol. |
| `UnknownTool(String)` | You allowed a tool that the server does not offer. |
| `HostileDescription { name, markers }` | The description of the tool contains suspicious phrases, so it was refused. |
| `OversizedSchema { name, size, cap }` | The schema of the tool is too large, so it was refused. It would be sent with every call to the model. |
| `UnusableName { name, reason }` | The name of the tool cannot be used, so it was refused. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Protocol.code` | `i64` | The number of the error. |
| `Protocol.message` | `String` | The text of the server, without keys. |
| `HostileDescription.name` | `String` | The name of the tool. |
| `HostileDescription.markers` | `String` | The phrases that were found. |
| `OversizedSchema.name` | `String` | The name of the tool. |
| `OversizedSchema.size` | `usize` | How large the schema is, in bytes. |
| `OversizedSchema.cap` | `usize` | How large it may be. |
| `UnusableName.name` | `String` | The name, shortened and safe to print. |
| `UnusableName.reason` | `&'static str` | What is wrong with it. |

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `PROTOCOL_VERSION` | `&str` | The version of the protocol that this client speaks. |

## Next steps

* [Use tools from an MCP server](../../tools/mcp.md)
