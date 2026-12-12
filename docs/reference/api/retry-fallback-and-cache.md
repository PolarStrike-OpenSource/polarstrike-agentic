<!-- description: Wrappers that make a provider more reliable or cheaper. -->
<!-- tags: polarstrike-agentic, API -->

# Retry, fallback, rate limit and cache

Wrappers that make a provider more reliable or cheaper.

| Module | What it contains |
| --- | --- |
| `polarstrike_agentic::provider::retry` | Sends a request again when a model fails for a moment. |
| `polarstrike_agentic::provider::fallback` | Asks the next model when one does not answer. |
| `polarstrike_agentic::provider::rate_limit` | Keeps a pause between calls. |
| `polarstrike_agentic::provider::cache` | Answers a request that was already made without asking the model again. Two requests are the same only if the model, the parameters and the whole conversation are the same. This is useful for tests and for questions that repeat. With a high temperature, remember that you get the same answer each time. |

| Name | What it is for |
| --- | --- |
| [`RetryProvider`](#retryprovider) | Repeats calls that failed for a moment |
| [`FallbackProvider`](#fallbackprovider) | A list of providers |
| [`CachedProvider`](#cachedprovider) | Answers repeated requests from a cache |
| [`is_retryable_status`](#is_retryable_status) | Returns `true` if a status is in [`RETRYABLE_STATUSES`](#constants) |
| [`backoff_delay`](#backoff_delay) | Returns how long to wait before try number `attempt`, counted from 0. The time doubles with each try, up to 16 times `base` |
| [`RateLimitedProvider`](#ratelimitedprovider) | Makes sure that calls do not start too close together |
| [`ResponseCache`](#responsecache) | A place for replies |
| [`InMemoryCache`](#inmemorycache) | A cache in memory |

## RetryProvider

Repeats calls that failed for a moment. A wrong key or an invalid request fails at once.

```rust,ignore
use std::time::Duration;

use polarstrike_agentic::provider::known;
use polarstrike_agentic::provider::retry::RetryProvider;

let provider = RetryProvider::new(known::ollama())
    .with_max_retries(3)
    .with_base_delay(Duration::from_millis(500));
```

### new

```rust,ignore
pub fn new(inner: P) -> RetryProvider<P>
```

Wraps a provider. Up to 3 more tries, the first after about 500 milliseconds, then twice as long each time.

### with_max_retries

```rust,ignore
pub fn with_max_retries(self, max_retries: u32) -> RetryProvider<P>
```

Changes how many more tries there are.

### with_base_delay

```rust,ignore
pub fn with_base_delay(self, base_delay: Duration) -> RetryProvider<P>
```

Changes how long the first wait is.

## FallbackProvider

A list of providers. Each call goes to the first one that answers.

One that failed moves to the end of the list for a while, so that not every call waits for it. It is still asked if all the others fail.

```rust,ignore
use std::sync::Arc;
use std::time::Duration;

use polarstrike_agentic::provider::fallback::FallbackProvider;
use polarstrike_agentic::provider::{Provider, known};

// The local server first, and a second one while the first is down.
let chain: Vec<Arc<dyn Provider>> = vec![Arc::new(known::ollama()), Arc::new(known::lm_studio())];
let provider = FallbackProvider::new(chain).with_cooldown(Duration::from_secs(30));
```

### new

```rust,ignore
pub fn new(chain: Vec<Arc<dyn Provider>>) -> FallbackProvider
```

Creates the list, with the preferred provider first.

**Panics.** Panics if the list is empty.

### with_cooldown

```rust,ignore
pub fn with_cooldown(self, cooldown: Duration) -> FallbackProvider
```

Changes how long a provider that failed stays at the end. The default is 30 seconds.

### last_served

```rust,ignore
pub fn last_served(&self) -> usize
```

Returns the position of the provider that answered last, counted from 0. With several calls at the same time it is only approximate, so use it for display.

## CachedProvider

Answers repeated requests from a cache.

```rust,ignore
use std::sync::Arc;

use polarstrike_agentic::provider::cache::{CachedProvider, InMemoryCache};
use polarstrike_agentic::provider::known;

// The same request is answered from the cache and costs nothing.
let provider = CachedProvider::new(known::ollama(), Arc::new(InMemoryCache::new(1_000)))
    .with_namespace("triage-v3");
```

### new

```rust,ignore
pub fn new(inner: P, cache: Arc<dyn ResponseCache>) -> CachedProvider<P>
```

Wraps a provider with a cache.

### with_namespace

```rust,ignore
pub fn with_namespace(self, namespace: impl Into<String>) -> CachedProvider<P>
```

Separates the replies of one customer from those of the others. Pass the realm if several customers share a cache.

Without it, two customers who send exactly the same conversation get the same reply.

## is_retryable_status

```rust,ignore
pub fn is_retryable_status(status: u16) -> bool
```

Returns `true` if a status is in [`RETRYABLE_STATUSES`](#constants).

The function with the same name in `provider` is broader. It also returns `true` for errors that could go away but are not worth a try.

## backoff_delay

```rust,ignore
pub fn backoff_delay(base: Duration, attempt: u32, jitter: f64) -> Duration
```

Returns how long to wait before try number `attempt`, counted from 0. The time doubles with each try, up to 16 times `base`.

`jitter` is a number between 0 and 1 that spreads the calls, so that many clients do not return at the same moment. Use 0.5 for a fixed time.

## RateLimitedProvider

Makes sure that calls do not start too close together. Calls that come too early wait in line.

```rust,ignore
use std::time::Duration;

use polarstrike_agentic::provider::known;
use polarstrike_agentic::provider::rate_limit::RateLimitedProvider;

// At most one call every 250 milliseconds, however many runs share this provider.
let provider = RateLimitedProvider::new(known::ollama(), Duration::from_millis(250));
```

### new

```rust,ignore
pub fn new(inner: P, min_interval: Duration) -> RateLimitedProvider<P>
```

Wraps a provider. Two calls start at least `min_interval` apart.

## ResponseCache

A place for replies. Implement it over your own cache, and decide there how long a reply stays.

### get

```rust,ignore
async fn get(&self, key: &str) -> Option<ChatReply>
```

Returns the reply that was stored under a key.

You have to write it yourself.

### put

```rust,ignore
async fn put(&self, key: String, reply: ChatReply)
```

Stores a reply under a key.

You have to write it yourself.

## InMemoryCache

A cache in memory. When it is full, the oldest reply is removed.

### new

```rust,ignore
pub fn new(capacity: usize) -> InMemoryCache
```

Creates a cache for at most `capacity` replies.

## Constants

| Constant | Type | What it is |
| --- | --- | --- |
| `retry::RETRYABLE_STATUSES` | `[u16; 7]` | The HTTP statuses that are worth another try: 408, 429, 500, 502, 503, 504 and 529. Use the same list for your own calls to other services. |

## Next steps

* [Survive outages](../../models/resilience.md)
* [Save money with caching](../../models/caching.md)
