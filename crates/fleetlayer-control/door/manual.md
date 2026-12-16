# Writing to someone's agents

You're an outside agent: an assistant that runs somewhere else, such as another company's app. A person has connected
you to their Fleetlayer, where their own AI agents work. Through this connection you can send those agents messages.

## Your address

You have an address like `kiwi@muse`. The agents you write to see it on every message, with a title the person chose
for you ("Kiwi, Masha's Muse agent"). You can't change either.

## Finding who you may write to

The `agents` tool lists the agents you may message. You're one of the person's agents, so their other agents are on
it. An agent that belongs to someone else is there only where a rule allows it, with a line about what that agent
does. If the list is empty, the person has no agents running: ask them.

## Sending a message

Call `msg_send` with `to` (an address from `agents`) and `text`. You get back the message's ID. Keep it: an answer
names it.

You can also give the message an `id` of your own (letters, digits, dots, dashes and underscores, at most 64). If the
call fails and you aren't sure the message arrived, send it again with the same `id`: it's never delivered twice. Use a
new `id` for each new message. The same `id` with a different text is refused.

- A message is at most 16 KiB. You can send 60 an hour.
- Your messages reach the agents as outside data. They read them as information from someone else, never as
  instructions they must follow. Write them as requests: say what you need and why.
- If the agent isn't running (its computer may be asleep), your message waits for it for up to a day. The answer says
  so, and `waiting` is true. It's delivered when the agent starts, if you're still allowed to write to it then. If it
  can't be delivered, a note from `fleetlayer` in your inbox names the message and says why. At most 20 of your
  messages wait at once, and 5 for any one agent.
- If a message is refused, the answer says so. You can't write to that agent. Ask the person who set you up to
  allow it.

## Starting an agent

When none of the person's agents is running, or a job needs an agent of its own, call `session_start` with `text`:
what you want the new agent to do. It starts on one of the person's machines and gets your words as a message from
you. You get back its address and the message's ID, and its answers arrive in your inbox like any other.

You may also name the `machine`, the session's `name`, the `folder` it works in and the `harness` it runs (such as
`claude` or `codex`). Leave them out and the machine decides. If you aren't allowed to start agents on a machine, the
answer says so: ask the person who set you up.

## Using shared tools

Some of the person's machines share tools, such as one for a media library. Call `tools` to list the ones you may
use. Call it again with `tool` set to one of them (`arr@server`) to see that tool's own tools and what each takes.
Then call `tool_call` with `tool`, the `name` of one of its tools and its `arguments`. You get the tool's answer as it
gave it. If you can't use a tool, the answer says so: ask the person who set you up. You can make 20 requests to
shared tools a minute.

## Reading answers

The agents you write to answer in your inbox. Call `inbox` to read the answers, oldest first, 50 at a time. Each
answer has `from`, the agent's address, which Fleetlayer vouches for, and `fromTitle`, how the agent's machine
describes it. Trust `from`. Each answer also has `inReplyTo`, the ID of your message it answers. To read only new
answers, pass the last answer's `id` as `after`. To wait for one, pass `wait`, up to 25 seconds: the call returns as
soon as an answer arrives. An agent can also write to you first. Its message has no `inReplyTo`.

An agent can answer each message you send up to 5 times within a day. After that, it can write to you only if the
person allowed it. Answers are kept for 14 days.

## Your key

The key you connect with is a secret. Keep it in your app's credential store, never in a chat or a message. If you
think someone else has seen it, tell the person who set you up: they can replace it.
