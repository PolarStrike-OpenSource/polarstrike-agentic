<!-- description: Build a workflow from steps and connections. -->
<!-- tags: polarstrike-agentic, API -->

# Workflow graphs

Build a workflow from steps and connections.

| Module | What it contains |
| --- | --- |
| `polarstrike_agentic::graph` | Workflows: several steps that share one state. A step reads the [`GraphState`](#graphstate) and returns an update. Your [`GraphState::apply`](#apply) adds the update to the state, so steps that run at the same time never overwrite each other by accident. Connections decide what comes next: always the same step, several at once, or a choice that depends on the state. Build a workflow with [`Graph::builder`](#builder) and run it with a [`GraphRunner`](running-a-workflow.md#graphrunner). It can loop, wait for a person, be stored and continue later. [`GraphBounds`](running-a-workflow.md#graphbounds) end it if it never finishes by itself. |
| `polarstrike_agentic::graph::presets` | Two workflows that are needed often, ready to use. [`reflection`](#reflection) lets one step write and another review until the result is good. [`supervisor`](#supervisor) lets one step hand out work. Both return an ordinary [`Graph`](#graph). |

| Name | What it is for |
| --- | --- |
| [`Graph`](#graph) | A finished workflow |
| [`GraphBuilder`](#graphbuilder) | Collects the steps and connections of a workflow |
| [`GraphState`](#graphstate) | The state that all steps of a workflow share |
| [`Router`](#router) | A function that reads the state and returns the names of the next steps |
| [`Branch`](#branch) | Where the workflow goes after a step |
| [`EdgeShape`](#edgeshape) | The connection after a step, as [`Graph::topology`](#topology) shows it |
| [`reflection`](#reflection) | Creates a workflow in which `maker` writes, `critic` reviews, and the two repeat until `approved` returns `true` |
| [`supervisor`](#supervisor) | Creates a workflow in which one step decides who works next |
| [`GraphBuildError`](#graphbuilderror) | Why a workflow could not be built |

## Graph

A finished workflow. It contains the steps and connections, not the state, so many runs can use it at the same time.

### builder

```rust,ignore
pub fn builder() -> GraphBuilder<S>
```

Starts a new workflow.

### entry

```rust,ignore
pub fn entry(&self) -> &str
```

Returns the name of the first step.

### node_names

```rust,ignore
pub fn node_names(&self) -> Vec<&str>
```

Returns the names of all steps in alphabetical order.

### topology

```rust,ignore
pub fn topology(&self) -> Vec<(String, EdgeShape)>
```

Returns each step and where it leads, in alphabetical order. Use it in a test that notices when a connection changes.

### interrupt_gates

```rust,ignore
pub fn interrupt_gates(&self) -> Vec<&str>
```

Returns the steps before which the workflow waits for a person.

### to_mermaid

```rust,ignore
pub fn to_mermaid(&self) -> String
```

Draws the workflow as a Mermaid diagram. A step that waits for a person is a hexagon, and a decision that depends on the state is a dashed line to a question mark.

```rust,ignore
let graph = Graph::builder()
    .node(FnNode::new("plan", |_s: Count| async { Ok::<_, NodeError>(1) }))
    .node(FnNode::new("act", |_s: Count| async { Ok::<_, NodeError>(1) }))
    .entry("plan")
    .edge("plan", "act")
    .edge("act", END)
    .interrupt_before("act")
    .build()?;
let mermaid = graph.to_mermaid();
assert!(mermaid.starts_with("flowchart TD"));
assert!(mermaid.contains("n0{{\"act\"}}")); // a step that waits for a person is a hexagon
assert!(mermaid.contains("n1 --> n0")); // from plan to act
```

### to_dot

```rust,ignore
pub fn to_dot(&self) -> String
```

Draws the workflow in the language of Graphviz, with the same content as [`to_mermaid`](#to_mermaid).

```rust,ignore
let graph = Graph::builder()
    .node(FnNode::new("triage", |_s: Count| async { Ok::<_, NodeError>(1) }))
    .entry("triage")
    .conditional("triage", |_count: &Count| vec![]) // decided from state at run time
    .build()?;
let dot = graph.to_dot();
assert!(dot.starts_with("digraph {"));
assert!(dot.contains("n0 -> c0 [style=dashed];")); // a decision is a dashed line
```

## GraphBuilder

Collects the steps and connections of a workflow.

### new

```rust,ignore
pub fn new() -> GraphBuilder<S>
```

Creates an empty one. [`Graph::builder`](#builder) does the same.

### node

```rust,ignore
pub fn node(self, node: impl Node<S> + 'static) -> GraphBuilder<S>
```

Adds a step. A step with the same name is replaced.

### add_node

```rust,ignore
pub fn add_node(self, node: Arc<dyn Node<S>>) -> GraphBuilder<S>
```

Adds a step that other workflows use too.

### entry

```rust,ignore
pub fn entry(self, name: impl Into<String>) -> GraphBuilder<S>
```

Sets the first step.

### edge

```rust,ignore
pub fn edge(self, from: impl Into<String>, to: impl Into<String>) -> GraphBuilder<S>
```

Connects a step to the next one. Use [`END`](#constants) as the target to end the path.

A second call for the same step replaces the first one. To start several steps, use [`fan_out`](#fan_out).

### fan_out

```rust,ignore
pub fn fan_out(
    self,
    from: impl Into<String>,
    targets: impl IntoIterator<Item = impl Into<String>>,
) -> GraphBuilder<S>
```

Starts several steps at the same time after a step.

### conditional

```rust,ignore
pub fn conditional(
    self,
    from: impl Into<String>,
    router: impl Fn(&S) -> Vec<String> + Send + Sync + 'static,
) -> GraphBuilder<S>
```

Lets a function read the state and choose the next steps. [`END`](#constants) or an empty list ends the path.

### interrupt_before

```rust,ignore
pub fn interrupt_before(self, name: impl Into<String>) -> GraphBuilder<S>
```

Waits for a person before a step runs.

The run ends as [`GraphOutcome::Interrupted`](running-a-workflow.md#graphoutcome) with a checkpoint. Continue it with [`GraphSession::resume`](running-a-workflow.md#resume) when the decision is there.

### build

```rust,ignore
pub fn build(self) -> Result<Graph<S>, GraphBuildError>
```

Checks the connections and returns the workflow.

**Errors.** Returns a [`GraphBuildError`](#graphbuilderror) if something is missing or does not exist.

## GraphState

The state that all steps of a workflow share. It is your own type.

Updates are applied one after another in a fixed order, even if their steps ran at the same time. The same inputs therefore give the same result.

```rust,ignore
#[derive(Clone)]
struct Draft { text: String, revisions: u32 }

enum Edit { Replace(String), Bump }

impl GraphState for Draft {
    type Update = Edit;
    fn apply(&mut self, update: Edit) {
        match update {
            Edit::Replace(t) => self.text = t,
            Edit::Bump => self.revisions += 1,
        }
    }
}
```

| Type | What it is |
| --- | --- |
| `Update` | What a step returns. An enum with one variant for each kind of change works well. |

### apply

```rust,ignore
fn apply(&self, update: Self::Update)
```

Adds an update to the state.

You have to write it yourself.

## Router

```rust,ignore
pub type Router<S> = Box<dyn Fn(&S) -> Vec<String> + Send + Sync>
```

A function that reads the state and returns the names of the next steps.

## Branch

Where the workflow goes after a step.

| Case | What it means |
| --- | --- |
| `To(Vec<String>)` | To these steps. Several names run at the same time. |
| `Cond(Router<S>)` | To the steps that the function returns. An empty list ends the path. |

## EdgeShape

The connection after a step, as [`Graph::topology`](#topology) shows it.

| Case | What it means |
| --- | --- |
| `Static(Vec<String>)` | It always goes to these steps. |
| `Conditional` | The state decides during the run, so no names can be shown. |

## reflection

```rust,ignore
pub fn reflection<S, M, C>(
    maker: M,
    critic: C,
    approved: impl Fn(&S) -> bool + Send + Sync + 'static,
) -> Result<Graph<S>, GraphBuildError>
where
    S: GraphState,
    M: Node<S> + 'static,
    C: Node<S> + 'static,
```

Creates a workflow in which `maker` writes, `critic` reviews, and the two repeat until `approved` returns `true`.

[`GraphBounds`](running-a-workflow.md#graphbounds) end it if that never happens.

```rust,ignore
let make = FnNode::new("make", |_s: D| async { Ok::<_, NodeError>(E::Made) });
let critique = FnNode::new("critique", |s: D| async move { Ok::<_, NodeError>(E::Judged(s.v >= 2)) });
let graph = presets::reflection(make, critique, |s: &D| s.ok).unwrap();
```

**Errors.** Returns a [`GraphBuildError`](#graphbuilderror) if both steps have the same name.

## supervisor

```rust,ignore
pub fn supervisor<S>(
    supervisor: impl Node<S> + 'static,
    workers: impl IntoIterator<Item = Arc<dyn Node<S>>>,
    route: impl Fn(&S) -> Option<String> + Send + Sync + 'static,
) -> Result<Graph<S>, GraphBuildError>
where
    S: GraphState,
```

Creates a workflow in which one step decides who works next.

After each turn, `route` reads the state and returns the name of a worker, or `None` to finish. After a worker, the supervisor has its turn again.

**Errors.** Returns a [`GraphBuildError`](#graphbuilderror) if two steps have the same name.

## GraphBuildError

Why a workflow could not be built. You see it before anything runs.

| Case | What it means |
| --- | --- |
| `NoEntry` | Nobody said where the workflow begins. Call [`GraphBuilder::entry`](#entry-1). |
| `UnknownEntry(String)` | The first step does not exist. |
| `UnknownSource(String)` | A connection begins at a step that does not exist. |
| `UnknownTarget { from, to }` | A connection leads to a step that does not exist. |
| `DanglingNode(String)` | Nothing comes after this step. Connect it to another one or to [`END`](#constants). |
| `Empty` | The workflow has no steps. |
| `UnreachableNode(String)` | Nothing leads to this step. Often a second [`GraphBuilder::edge`](#edge) replaced the first one. |
| `NameCollision(String)` | Two steps given to [`presets::reflection`](#reflection) or [`presets::supervisor`](#supervisor) have the same name. |

| Field | Type | What it holds |
| --- | --- | --- |
| `UnknownTarget.from` | `String` | The step where it begins. |
| `UnknownTarget.to` | `String` | The name that does not exist. |

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `graph::END` | `&str` | The name that ends a path. Connect a step to it when nothing comes after. |

## Next steps

* [Build a workflow](../../workflows/build-a-workflow.md)
