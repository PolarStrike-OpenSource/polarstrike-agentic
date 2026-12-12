<!-- description: Pay less for text the provider has already read, and answer repeated requests without calling it at all. -->
<!-- tags: polarstrike-agentic, Providers, Cost -->

# Save money with caching

There are two caches, and they save money in different ways.

| | Prompt cache | Reply cache |
| --- | --- | --- |
| Who keeps it | The provider | You |
| What is reused | The beginning of your request | The whole reply |
| A call is made | Yes, for less money | No |
| The model answers again | Yes | No, you get the stored answer |
| Use it for | Long runs with many rounds | Tests, evaluations and questions that repeat |
| Counts toward your limits | Yes | No |

## Pay less for what was already read

Each round of a run sends the same instructions and everything that happened so far. In the tenth round, the provider reads the first nine again, and you pay for it again. With prompt caching, it charges a lower price for the part it already knows.

```rust,ignore
let params = ChatParams::new("claude-sonnet-5-5").with_prompt_cache(PromptCache::System);
```

| Setting | What is cached | When to use it |
| --- | --- | --- |
| `PromptCache::Off` | Nothing is marked. This is the default. | Short runs |
| `PromptCache::System` | Your instructions and the list of tools | Most runs with several rounds |
| `PromptCache::SystemAndTranscript` | Also everything said so far | Long runs with many tool calls |

The model reads the same text in all three cases. Only the bill changes.

Anthropic needs this setting. OpenAI and hosts like it cache on their own and ignore it, and you still see what was saved.

### Tell the limits about the lower price

Until you declare a price for cached text, it counts at the full price. That way a guess can never let a run spend more than you allowed.

```rust,ignore
let pricing = Pricing::per_million(3_000_000, 15_000_000).with_anthropic_cache_rates();
let bounds = Bounds::default().with_pricing(pricing);
```

`with_anthropic_cache_rates` sets a tenth of the normal price for reading and one and a quarter for writing. Compare that with your own price list, and use [`with_cache_rates`](../reference/api/limits-and-prices.md#with_cache_rates) for other numbers.

### Check that it pays off

Writing to the cache costs more than a normal token. A short run can therefore cost more with caching than without. Measure it:

```rust,ignore
let percent = outcome.usage().cache_hit_percent();
println!("{percent}% of the prompt came from the cache");
```

In a long run the number should climb. If it stays near zero, something at the beginning of your prompt changes every time, such as a date or a random id. Move it to the end.

## Answer a repeated request yourself

```rust,ignore
let provider = CachedProvider::new(known::openai(key), Arc::new(InMemoryCache::new(1_000)))
    .with_namespace("acme");
```

A request that is identical to an earlier one gets the stored reply. Identical means the same model, the same options and the same conversation, word for word. A cached reply never ends up in a different conversation.

The tokens of a stored reply are reported as `cached_tokens`. They do not count toward your limits, because nothing was spent. The record says that the reply came from the cache.

> [!WARNING]
> Give each customer a namespace. Two customers can send exactly the same request, for example when a form has no customer data in it. Without a namespace, the second one reads the answer made for the first.

* `InMemoryCache` holds as many replies as you tell it. When it is full, the oldest one goes.
* For a cache that several processes share, implement [`ResponseCache`](../reference/api/retry-fallback-and-cache.md#responsecache) over your own store.
* Leave it out when you want a fresh answer every time, for example for creative text.

## Next steps

* [Control spending](../running/spending.md)
* [Survive outages](resilience.md)
* [Test and evaluate](../operate/evaluation.md)
