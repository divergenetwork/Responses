# Responses

Responses for [Diverge](https://github.com/divergenetwork/Diverge): the
tool an agent answers the requests made of it with. It is the other
half of [Requests](https://github.com/divergenetwork/Requests), which
lets an agent ask.

| | |
|---|---|
| **Image** | [`registry.diverge.network/diverge/responses`](https://diverge.network/registry/diverge/responses) |
| **Document** | [`.diverge/DIVERGE.md`](.diverge/DIVERGE.md) |

An agent turns listening on, is sent a message when a request comes,
and answers it.

| tool | what it does |
|---|---|
| `start_listen` | begins listening, for everyone or for the senders it says |
| `stop_listen` | stops listening |
| `list_requests` | whether it is listening, and the requests that wait |
| `read_request` | one request's question |
| `create_response` | answers one |

```text
<Responses>
New request from ronald.alice.
</Responses>
```

A request reaches an agent's Responses only when it is made of that
tool. The [document](.diverge/DIVERGE.md) says how to give
it to an agent, and how to ask one.

What follows is for working on this repository.

## How it is built

`src/listen.rs` is the civilization's side: the civilization's list of
the requests made of the tool, kept open, what is heard on it, and an
answer put by a request's id.
`src/responses.rs` is the rest: the requests that wait, the
senders, and what is announced. Its tests play the civilization's part, and
need no database: what is kept has a store in memory for them.

## Releasing

By hand, from Actions: **release responses**. The version is the
`version` in [`Cargo.toml`](Cargo.toml).

## License

[MIT](LICENSE), © Objective Artificial Intelligence, Inc.
