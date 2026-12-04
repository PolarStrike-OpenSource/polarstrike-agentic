# Cancelling a run, and keeping the trail

A supervisor decides an agent must stop: an incident is over, an approval was revoked, a
deployment is draining. This example stops a run that is mid-model-call and shows what the
audit trail says afterwards.

## Stopping the work is the easy half

Dropping the run future stops the work immediately, and that is the right way to stop it, no
polled flag, no waiting for the current round. The example does exactly that, with a
`tokio::select!` between the run and a supervisor:

```rust,ignore
let stopped = tokio::select! {
    outcome = runner.run(&mut session) => { /* it finished on its own */ false }
    () = supervisor_says_stop() => true,
};
```

The provider here never answers, it sleeps for an hour, because the case worth showing is a
run that is genuinely in flight, not one that was about to finish anyway.

## The trail is the hard half

A dropped future leaves records that simply stop. Nothing in them says whether a person
decided this, the process crashed, or the host was rebooted, and those call for very different
responses from whoever reads the trail next.

`StopReason::Cancelled` is how a run says a person stopped it. Reaching it needs a session that
outlives the dropped future, and that is why the example calls
`AgenticBuilder::assemble` rather than `ask`:

```rust,ignore
let (mut session, parts) = AgenticBuilder::text(..).instructions(..).assemble(turns)?;
let runner = parts.runner();
// ... select! ...
session.stop_now(StopReason::Cancelled);   // reachable: the session was borrowed, not owned
```

`ask` and `run` own the session they build, so dropping their future drops the session with it
and there is nothing left to record on. `assemble` does the same assembly, system prompt,
protocol wired to the registry, bounds, and hands back both halves.

## What the trail actually says

Two records, and the first is the one worth reading twice:

```text
seq 1  Turn abandoned   The pending model round was abandoned: its provider call was dropped
                        without a reply ... Whether the endpoint generated -- and billed --
                        before the drop is not knowable from here, so reconcile spend against
                        the provider, not against this trail.
seq 2  Session stopped  given up by its driver
```

The session does not claim the round cost nothing. It was dropped mid-flight, so what the
endpoint did with it is genuinely unknown here, and the record says so instead of guessing in
either direction.

`StopReason::Cancelled.is_budget()` is `false`. That matters more than it looks: a cancelled
run reported as a budget stop sends someone to raise a ceiling that was never reached.

## What this does NOT do

The supervisor is a `sleep`. There is no operator identity on the cancellation, no
authorisation check on who may stop a run, and no way to resume afterwards, a cancelled
session is over. A deployment supplies the first two, and `examples/pause_and_resume` is the
one to read if what you want is a run that continues later rather than one that ends.

Nothing is cancelled *inside* a tool. A tool already dispatched runs to its own timeout; the
cancellation lands between turns, which is the boundary the kernel makes decisions on.
