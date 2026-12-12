<!-- description: Retry a short failure, switch to a second model and respect a rate limit. -->
<!-- tags: polarstrike-agentic, Providers, Reliability -->

# Survive outages

Models time out, refuse requests and go down. Each wrapper on this page adds one behavior to a [provider](providers.md) and is a provider itself, so you can combine them.

## Retry a short failure

```rust,ignore
let provider = RetryProvider::new(known::openai(key))
    .with_max_retries(3)
    .with_base_delay(Duration::from_millis(500));
```

It tries again after a lost connection, a rate limit and a server error, and waits longer each time. If the provider says how long to wait, that time is used. It does not repeat a request that would fail the same way again, such as one with a wrong key.

| Failure | Repeated |
| --- | --- |
| The connection broke, or the request took too long | Yes |
| 408, 429, 500, 502, 503, 504 and 529 | Yes |
| Any other status, such as 401 or 404 | No |
| The model refused, or the reply could not be read | No |

Waiting times differ a little at random, so many runs do not all come back at the same moment.

## Switch to a second model

```rust,ignore
let provider = FallbackProvider::new(vec![
    Arc::new(known::openai(key)),
    Arc::new(known::ollama()),
])
.with_cooldown(Duration::from_secs(30));
```

Providers are tried in order. One that fails goes to the end of the line for the cooldown, so a run does not wait for it on every round. If all the others fail too, it is still tried.

A refusal is not an outage. When a provider declines a request, for example because of a content filter, the next one gets it, but the first stays first for everything else. If all of them fail, you get the last error.

Each gets the same model name from your `ChatParams`. Use endpoints that know that name, or a gateway that translates it.

The [record](../operate/records.md) shows which model answered each round, and `outcome.attributions()` lists them all.

## Respect a rate limit

```rust,ignore
let provider = RateLimitedProvider::new(known::ollama(), Duration::from_millis(250));
```

At least this much time passes between the start of two calls. Share one instance between all runs, because the spacing belongs to the instance.

## Combine them

Order matters. Put the retry closest to the model, so a short failure is handled where it happened, and a [cache](caching.md) on the outside, so a stored reply never waits:

```rust,ignore
let first = RetryProvider::new(known::openai(key)).with_max_retries(2);
let second = RetryProvider::new(known::ollama()).with_max_retries(2);

let provider = CachedProvider::new(
    RateLimitedProvider::new(
        FallbackProvider::new(vec![Arc::new(first), Arc::new(second)]),
        Duration::from_millis(100),
    ),
    Arc::new(InMemoryCache::new(1_000)),
)
.with_namespace("acme");
```

A streamed run works with all of them. A reply that has started to arrive is not retried, because the reader has already seen part of it.

## Remember the clock

Retries and waiting use up the [wall clock](../concepts/budgets.md) of the run. If you allow long retries, raise it. When everything fails, the run ends as `Failed` with the last error, and the record up to that point is complete.

## Next steps

* [Connect a model](providers.md)
* [Control spending](../running/spending.md)
* [Outcomes, events and errors](../reference/outcomes.md)
