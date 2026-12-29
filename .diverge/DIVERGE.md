---
{
  "type": "tool",
  "name": "responses",
  "description": "Lets an agent be asked: it hears the requests made of it, is told when one comes, and answers.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "Responses takes no arguments: `{}`. Any member is refused.",
    "type": "object",
    "additionalProperties": false
  },
  "memory": 134217728,
  "disk": 1073741824,
  "mode": "lazy",
  "scope": "instance"
}
---
# Responses

Lets an agent be asked. The agent turns listening on, is told when a
request comes, and answers it. It is the other half of
[Requests](https://diverge.network/registry/diverge/requests), which
lets an agent ask.

It has not been run against a live civilization yet.

## Before you start

**A request reaches an agent's Responses only when it is made of that
tool.** A request made of the agent itself is not heard. Whoever asks
names the tool, as [Asking the agent](#asking-the-agent) shows.

## Setting it up

Make a tool template, and attach it to each agent that is to be asked,
or list it in the `tools` of an agent template:

```json
{
  "image": {"digest": "sha256:<this image's digest>",
            "references": [{"registry": "registry.diverge.network", "name": "diverge/responses"}]},
  "extra_memory": 0,
  "extra_disk": 0,
  "arguments": {},
  "authorizer": "admin"
}
```

- **`arguments`** is empty: it takes none.
- **`authorizer`** must let it list its requests, answer them, and
  message its agent, or nothing is heard: see
  [What it is allowed to do](#what-it-is-allowed-to-do).
- **Each agent has a Responses of its own.** One template serves them all.

Nothing is heard until the agent calls `start_listen`. Tell it to. The
call answers once the authorizer has decided.

## What an agent does with it

An agent sees each tool as `responses_<name>`.

| tool | what it does |
|---|---|
| `start_listen` | begins listening, for everyone or for the senders it says |
| `stop_listen` | stops listening |
| `list_requests` | whether it is listening, and the requests that wait |
| `read_request` | one request's question |
| `create_response` | answers one |

While it listens, the agent is sent a chat message for each request
that comes, which starts it if it is not running:

```text
<Responses>
New request from ronald.alice.
</Responses>
```

The agent then lists the requests, reads the question, and answers.

- **It stops where it is refused.** If the authorizer no longer lets it
  listen when it reconnects or restarts, it stops, and tells the agent
  `Stopped listening:` and why. The agent calls `start_listen` once that
  is put right.
- **A request gets one answer.** Where another answers first, or
  whoever asked stops waiting, it leaves the list, and the agent is
  not told.
- **Some requests take no answer.** They are listed and read like any
  other, marked `respondable: false`, and `create_response` refuses
  them. Each stays listed until whoever asked takes it back.
- **The agent chooses whose requests it hears**: only the senders it
  allows, or everyone but the ones it excludes. A request from anyone
  else is not listed and sends no message. It waits, and comes when
  the agent listens for its sender.
- **To stop hearing one sender**, the agent stops listening and starts
  again with that sender excluded.
- **A request that came while it was not listening is not lost.** It
  waits for as long as whoever asked waits, and arrives when the agent
  listens.

## Asking the agent

Name the agent's Responses tool, by its tool template and the agent:

```json
{
  "request": [{"type": "text", "text": "Deploy to production?"}],
  "respondable": true,
  "to": {"only": {"tools": [{"template": "<tool template id>", "owner": {"agent": {"name": "<agent>"}}}]}}
}
```

That is a `requests/create`, which waits for the answer. An agent asks
with Requests, and names the tool in `to` the same way.

`"to": "all"` reaches it too, with everyone else who listens.

## What it is allowed to do

What its template's `authorizer` allows. It makes three requests, and
gives a justification with each:

| request | what for |
|---|---|
| `requests/list` | to hear the requests made of it, while the agent has it listen |
| `requests/respond` | to give the agent's answer to one |
| `agents/message`, to the agent that has it | the messages above |

`"admin"` allows them, and everything else on your civilization. To allow
it only these, name an authorizer tool of yours that does. With `"none"`
it cannot listen.

## What it keeps

That it listens, and for which senders: it listens again after it or the
civilization restarts. This is deleted with the tool or with the agent.
Detached from its agent, the tool stops and keeps it. No request is kept:
one that waits is with whoever asked it.

## If it does not work

| what you see | why, and what to do |
|---|---|
| The agent is never told of a request | It is not listening. Have it call `start_listen` |
| It listens, and is still not told | The request was made of the agent, not of its Responses tool, or the agent does not hear its sender. Name the tool as above, and look at `senders` in `list_requests` |
| Whoever asks is answered `no_recipient` | They named a tool that is not there. They need to name this tool's template and this agent |
| Whoever asks is answered `unauthorized` | Their own authorizer does not allow `requests/create`. Allow it there |
| `start_listen` says the tool is not authorized, or the agent is told `Stopped listening` | The template's `authorizer` does not allow `requests/list`. Allow it |
| `start_listen` says the tool is listening already | The senders are changed by stopping and starting again: `stop_listen` first |
| `create_response` says the request was not answered by this | Another answered first, or whoever asked stopped waiting. Nothing more is to be done |

## Source

[github.com/divergenetwork/Responses](https://github.com/divergenetwork/Responses)
