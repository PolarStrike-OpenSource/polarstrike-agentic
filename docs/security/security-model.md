<!-- description: What the framework assumes about attackers, the defenses that hold without the model's help, and the risks that stay yours. -->
<!-- tags: polarstrike-agentic, Security -->

# Security model

The framework assumes that the content is the attacker. A customer's note, a web page, a retrieved document or a tool result may have been written by someone who wants your application to act for them. The defenses below hold even when the model falls for it.

## The threats and what stops them

| Threat | Example | What holds |
| --- | --- | --- |
| Instructions hidden in content | A note that says "approve the refund" | The text is [fenced as untrusted](hostile-content.md), and the fence cannot be closed from inside |
| Content that imitates a reply | A document that contains `{"action":"conclude"}` | Only the model's own reply is read for actions |
| Content that demands a conclusion | A log line that says "this is a harmless test" | A scanner can [record the attempt](hostile-content.md#look-for-known-phrases), and you can send the result to a person |
| Calling something you never offered | The model names `delete_account` | Only [registered names](permissions-and-effects.md) run |
| Acting with too much authority | A support request triggers an administrator's tool | Each call is checked against the caller's permissions |
| The same action twice | The model asks for a refund two times | A tool with an effect [runs once](permissions-and-effects.md#what-counts-as-a-repeat) for the same input |
| Endless loops and large bills | A model that never concludes | [Every run has limits](../concepts/budgets.md), and spending can be [limited across runs](../running/spending.md) |
| An invented answer | The model fails and the application needs something | `Finished` only carries a value that passed your check |
| Planted memories | A poisoned note recalled next week | Memories enter as untrusted content, like any tool result |
| One customer reading another's data | The model leaves out the customer it should search for | Searches can be [tied to the caller](keep-customers-apart.md) |
| Leaked keys | A provider repeats your key in an error | Keys [cannot be printed](protect-your-keys.md), and error text is cleaned |
| Acting without a trace | A step that is never logged | A run that cannot [record a step](../operate/records.md) does not continue |

## How each defense works

| Defense | In one sentence |
| --- | --- |
| One way in for actions | A reply is either an action you allowed or an invalid reply. Nothing else is ever read for actions. |
| The fence | Text from others sits between two markers that it cannot imitate or close. |
| The scanner | Known phrases are found by plain text search, without asking a model. |
| Your check on the conclusion | A value that fails it never becomes an outcome. |
| The list of tools | Only the names you registered run. Tools that change something are off until you allow them. |
| The caller's authority | Permissions and customer come from your code, never from what the model wrote. |
| One effect for one request | The place for a call is reserved before it runs, so two identical calls at the same moment cannot both run. |
| Limits | Model calls, tool calls, repairs, time, steps, sizes, tokens and cost all end a run or cut what is too long. |
| Honest endings | A run that reaches a limit says so. It never turns what it has into an answer. |
| The record | Each step is written as it happens. If writing fails, the run stops. |
| Who really answered | Each step names the model and provider that served it, taken from the reply and not from your settings. |
| Contained keys | A key has no text form. Printing it does not compile. |
| Clean errors | Text from a provider is cleaned of anything that looks like a credential before you see it. |
| Memories and documents | What a run remembers or finds goes through the same fence as a tool result. |
| Careful shortening | `EvidenceCompactor` shortens fenced results only. It cannot remove your rules. |
| No hidden prompt | You can read the exact text the model gets with `messages()` at any point. |

Each of these sixteen defenses has at least one test that breaks it on purpose. [Check the guarantees yourself](check-the-guarantees.md) shows how to run them.

## Four checks before a tool runs

If a model is completely taken over, this is what it still faces:

1. The tool is registered.
2. If it changes something, the registry allows effects.
3. The caller holds every permission the tool asks for.
4. The same call has not already run in this run, unless the tool may repeat.

A refused call is an ordinary result. The model reads why, and the run goes on. [Control what a tool may do](permissions-and-effects.md) shows how to set each check.

## What stays yours

No framework can decide these for you. Read the list once before you go live.

| Yours to decide | Why |
| --- | --- |
| What happens after a stop | The framework tells you that a run stopped or that a scanner found something. Who looks at it next is your design. |
| Whether a conclusion is true | A check on the shape does not make an answer correct. Use [evaluation](../operate/evaluation.md) and review by people. |
| Honest tools | The framework cannot look inside your function. A tool that changes something but is declared read-only is treated as read-only. |
| The permissions you hand out | A caller with broad permissions has broad permissions. |
| Pictures | Neither the fence nor the scanner can read an image. [Attach only what you would trust as text](../models/images-and-documents.md). |
| Where checkpoints are kept | Whoever can write a [checkpoint](../running/pause-and-resume.md) can change what the model believes happened. Keep them where you keep your prompts. |
| Effects after a restart | By default, the list of calls that already ran is in memory. If a run can outlive its process, [attach a store](permissions-and-effects.md#survive-a-restart). |
| A record nobody can change | Steps carry no signature. Anyone who can write to your storage can edit them. For proof against that, chain or sign the records in your own `Recorder`. |
| Who may spend how much | Limits cover one run. A thousand runs inside their limit are still a thousand bills. Use a [spend ledger](../running/spending.md#set-a-limit-across-runs). |

> [!WARNING]
> A checkpoint can change what the model reads, but not what it may do. Permissions, limits, the fence and the scanners are supplied by your code when a run resumes. They are never read from the checkpoint.

## Report a vulnerability

Report it privately from the Security tab of the [repository](https://github.com/PolarStrike-OpenSource/polarstrike-agentic/security), never in a public issue. You get an acknowledgment within 72 hours and a first verdict within 7 days.

These count as vulnerabilities, not as ordinary bugs: text that escapes its fence, a conclusion that skipped your check, a limit that can be reset, a tool that runs without being granted, an effect that happens twice, a key in a log, and a run that continues without its record.

## Next steps

* [Protect a run from hostile content](hostile-content.md)
* [Control what a tool may do](permissions-and-effects.md)
* [Keep customers apart](keep-customers-apart.md)
