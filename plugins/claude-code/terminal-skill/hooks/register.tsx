// Fleetlayer in Claude Code's terminal (sc-10596): the questions waiting for a person, shown in the band above the
// prompt. This session's own question is a card there, with its options on number keys and a box for the person's own
// words; one line under it says how many wait in other sessions, and opens them to answer in place. A question
// outlives its session: on one whose session has ended, the card says answering resumes it, and `x` dismisses a
// question nobody needs any more (twice, so one stray key doesn't).
//
// The list comes from `fleetlayer ask pending --follow --json`, which the control plane wakes on every change: nothing
// here polls. An answer goes through `fleetlayer ask answer`, as from this session's terminal: a question isn't a
// security event (the agent asking could skip it), so it needs no more proof than a message from this session would.

import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { Answer, Draft, Pending, Question } from '../types'

const pending = atom({ plugin: 'fleetlayer-terminal', key: 'pending' } as const, [] as Pending[])
const trouble = atom({ plugin: 'fleetlayer-terminal', key: 'trouble' } as const, null as string | null)
const shown = atom({ plugin: 'fleetlayer-terminal', key: 'shown' } as const, null as string | null)
const expanded = atom({ plugin: 'fleetlayer-terminal', key: 'expanded' } as const, false)
const draft = atom({ plugin: 'fleetlayer-terminal', key: 'draft' } as const, null as Draft | null)
const sent = atom({ plugin: 'fleetlayer-terminal', key: 'sent' } as const, null as { key: string; text: string; isError: boolean } | null)
const dismissing = atom({ plugin: 'fleetlayer-terminal', key: 'dismissing' } as const, null as string | null)

/** How long what happened to an answer stays in the band once its question has gone. */
const SAID_MS = 30000

/** A form's place in the card: its session and ID. A new version is a new draft. */
export const keyOf = (p: Pending) => `${p.sessionId} ${p.form.id}`
const draftKey = (p: Pending) => `${keyOf(p)} v${p.form.version}`

/** Options a question offers: Yes and No for a yes-or-no one, none for words only or a step (its Done is a key). */
export const optionsOf = (q: Question): string[] =>
  q.kind === 'yesNo' ? ['Yes', 'No'] : q.kind === 'text' || q.kind === 'done' ? [] : (q.options ?? []).map(o => o.label)

/** Whether its options are boxes to tick, then send: a pick-any. */
export const ticks = (q: Question): boolean => q.kind === 'many'

/** How long ago, in a few characters. */
export const ago = (at: string | undefined, now: number): string => {
  const t = at ? Date.parse(at) : NaN
  if (!Number.isFinite(t)) return ''
  const m = Math.max(0, Math.floor((now - t) / 60000))
  return m < 1 ? 'now' : m < 60 ? `${m}m` : m < 1440 ? `${Math.round(m / 60)}h` : `${Math.round(m / 1440)}d`
}

/** Splits a stream into whole lines, keeping a part line for the next piece. */
export const lines = (buffer: string, text: string): [string[], string] => {
  const all = (buffer + text).split('\n')
  const rest = all.pop() ?? ''
  return [all.filter(l => l.trim() !== ''), rest]
}

/** The form shown in the card: the one picked, else this session's first, else none. */
export const current = (list: Pending[], picked: string | null): Pending | null =>
  (picked !== null ? list.find(p => keyOf(p) === picked) : undefined) ?? list.find(p => p.mine) ?? null

/** Follows the questions for the session's life, starting again (after a pause) when the command ends. */
async function follow($: EngineInterface) {
  const env = await $.process.hookEnv()
  let pause = 2000
  for (;;) {
    let buffer = ''
    let stderr = ''
    const started = await $.clock.now()
    try {
      const child = $.process.spawn({ argv: ['fleetlayer', 'ask', 'pending', '--follow', '--json'], env })
      for await (const { stream, text } of child) {
        if (stream === 'stderr') {
          stderr = (stderr + text).slice(-2000)
          continue
        }
        const [got, rest] = lines(buffer, text)
        buffer = rest
        for (const line of got) {
          let v: { questions?: Pending[]; error?: string }
          try {
            v = JSON.parse(line)
          } catch {
            continue
          }
          if (v.questions) {
            const list = v.questions
            await update($, pending, () => list)
            await update($, trouble, () => null)
            pause = 2000
          } else if (v.error) {
            const why = v.error
            await update($, trouble, () => why)
          }
        }
      }
      // It ended: say why, from what it last wrote (an older fleetlayer without `ask pending`, a node that's gone).
      const why = stderr.trim().split('\n').pop()
      if (why) await update($, trouble, () => why)
    } catch (e) {
      // `fleetlayer` isn't on this machine's PATH, or can't start.
      await update($, trouble, () => `fleetlayer ask pending didn't start: ${String(e)}`)
    }
    // A run that lasted a while was ending normally (a node restart): start again soon.
    if ((await $.clock.now()) - started > 60000) pause = 2000
    await $.clock.sleep(pause)
    pause = Math.min(pause * 2, 60000)
  }
}

/** What `fleetlayer ask answer --json` said happened: its `said` line, which carries the plane's note for the person
 * (the asking session had ended and answering resumed it), or the note alone from an older fleetlayer. */
export const outcome = (stdout: string): { text: string; taken: boolean } | null => {
  try {
    const v = JSON.parse(stdout) as { said?: string; form?: { taken?: boolean; note?: string } }
    const note = v.form?.note
    const text = v.said ?? (note ? `Sent. ${note}` : 'Sent.')
    return { text: note && !text.includes(note) ? `${text} ${note}` : text, taken: v.form?.taken === true }
  } catch {
    return null
  }
}

/** Sends the answer, or the dismissal (`answers` null), as from this session's terminal. */
async function send($: EngineInterface, p: Pending, answers: Answer[] | null) {
  const key = draftKey(p)
  await update($, sent, () => ({ key, text: answers ? 'Sending…' : 'Dismissing…', isError: false }))
  const argv = [
    'fleetlayer', '--json', 'ask', 'answer', `${p.sessionId}@${p.node}`, p.form.id,
    '--version', String(p.form.version),
    ...(answers ? ['--answers', JSON.stringify(answers)] : ['--dismiss']),
  ]
  const r = await $.process.run(argv, { env: await $.process.hookEnv(), timeoutMs: 60000 })
  const o = outcome(r.stdout)
  const text = o?.text ?? ((r.stderr.trim().split('\n').pop() ?? '') || 'fleetlayer ask answer failed')
  const isError = r.exitCode !== 0 || o?.taken !== true
  await update($, sent, () => ({ key, text, isError }))
  // Its question leaves the list once taken (or answered elsewhere); the line stays a while after it so the person
  // reads what happened, then goes.
  void $.clock
    .sleep(SAID_MS)
    .then(() => update($, sent, s => (s?.key === key ? null : s)))
    .catch(() => undefined)
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    void follow($)
    return started
  })

  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    const list = await read($, pending)
    const status = await read($, sent)
    // What happened to an answer whose question has gone from the list (taken, and so not waiting any more).
    const said = status !== null && !list.some(p => draftKey(p) === status.key) ? status : null
    if (e.props.hasSurvey || (list.length === 0 && said === null)) return next(e)
    const { Box, Button, Input, Text } = $.ui.resolve(e)
    const card = current(list, await read($, shown))
    const others = list.filter(p => !p.mine)
    const isOpen = await read($, expanded)
    const now = await $.clock.now()
    const problem = await read($, trouble)

    const rows = []
    if (card !== null) {
      const key = draftKey(card)
      const saved = await read($, draft)
      const d: Draft =
        saved?.key === key ? saved : { key, step: 0, answers: card.form.questions.map(() => ({})) }
      const step = Math.min(d.step, card.form.questions.length - 1)
      const q = card.form.questions[step] ?? { question: '', kind: 'text' }
      const options = optionsOf(q)
      const total = card.form.questions.length
      const chosen = d.answers[step]?.chosen ?? []
      const boxes = ticks(q)

      // One answer more: on to the next question, or send the form after the last.
      const answer = async (a: Answer) => {
        const answers = d.answers.map((x, i) => (i === step ? a : x))
        if (step + 1 < total) {
          await update($, draft, () => ({ key, step: step + 1, answers }))
          return
        }
        await update($, draft, () => ({ key, step, answers }))
        await send($, card, answers)
      }

      rows.push(
        <Box key="head" flexDirection="row" justifyContent="space-between">
          <Text wrap="truncate-end">
            <Text color="claude" bold>{card.mine ? 'Your question' : card.address}</Text>
            {card.form.title ? <Text> · {card.form.title}</Text> : null}
          </Text>
          <Text dimColor>
            {total > 1 ? `${step + 1} of ${total} · ` : ''}
            {card.form.id} · {ago(card.form.askedAt, now)}
          </Text>
        </Box>,
      )
      if (card.form.to) rows.push(<Text key="to" dimColor>For {card.form.to} only</Text>)
      if (card.ended) rows.push(<Text key="ended" dimColor>This session has ended: answering resumes it.</Text>)
      rows.push(<Text key="q">{q.question}</Text>)
      options.forEach((label, i) => {
        const hotkey = i < 9 ? String(i + 1) : undefined
        const isPicked = chosen.includes(i)
        const note = q.recommended === i ? ' (recommended)' : ''
        const press =
          boxes
            ? () =>
                update($, draft, () => ({
                  key,
                  step,
                  answers: d.answers.map((x, j) =>
                    j === step ? { chosen: isPicked ? chosen.filter(c => c !== i) : [...chosen, i].sort() } : x,
                  ),
                }))
            : () => answer({ chosen: [i] })
        rows.push(
          <Button key={`option-${i}`} plain hotkey={hotkey} onPress={press}>
            {boxes ? (isPicked ? '[x] ' : '[ ] ') : ''}
            {label}
            <Text dimColor>{note}</Text>
          </Button>,
        )
      })
      // A step (sc-10984, Nathan's q_37): `d` answers Done at once; `n` opens a box for what's in the way.
      if (q.kind === 'done') {
        if (!d.noting) {
          rows.push(
            <Button key="done" plain hotkey="d" onPress={() => answer({ chosen: [0] })}>
              Done
            </Button>,
          )
        }
        if (q.other !== false && !d.noting) {
          rows.push(
            <Button key="note" plain dimColor hotkey="n" onPress={() => update($, draft, () => ({ ...d, step, noting: true }))}>
              Can’t do it yet
            </Button>,
          )
        }
      }
      if (q.kind === 'many') {
        rows.push(
          <Button key="next" plain hotkey="s" onPress={() => answer({ chosen })}>
            {step + 1 < total ? 'Next' : 'Send'}
          </Button>,
        )
      }
      if (q.kind === 'text' || (q.kind === 'done' ? d.noting === true : q.other !== false)) {
        rows.push(
          <Input
            key={`words-${key}-${step}`}
            label={q.kind === 'text' ? 'Answer' : q.kind === 'done' ? 'What’s in the way' : 'Or in your own words'}
            submitLabel={step + 1 < total ? 'next' : 'send'}
            onSubmit={text =>
              text.trim() === '' ? undefined : answer(chosen.length > 0 && q.kind !== 'done' ? { chosen, text } : { text })
            }
          />,
        )
      }
      if (status?.key === key) {
        rows.push(
          <Text key="sent" color={status.isError ? 'error' : 'success'} wrap="wrap">
            {status.text}
          </Text>,
        )
      }
      // Dismiss: the question ends for everyone and its asker is told. The first press asks, the second sends.
      const isDismissing = (await read($, dismissing)) === key
      rows.push(
        <Button
          key="dismiss"
          plain
          dimColor={!isDismissing}
          hotkey="x"
          onPress={async () => {
            if (!isDismissing) return update($, dismissing, () => key)
            await update($, dismissing, () => null)
            await send($, card, null)
          }}
        >
          {isDismissing ? 'Dismiss it for everyone? Press x again' : 'Dismiss'}
        </Button>,
      )
      if (!card.mine) {
        rows.push(
          <Button key="back" plain dimColor hotkey="b" onPress={() => update($, shown, () => null)}>
            {list.some(p => p.mine) ? 'Back to this session’s question' : 'Close'}
          </Button>,
        )
      }
    }

    // Every other session's questions: one line, opened to a list to pick from.
    const elsewhere = others.filter(p => card === null || keyOf(p) !== keyOf(card))
    if (elsewhere.length > 0) {
      const n = elsewhere.length
      rows.push(
        <Button key="others" plain dimColor={card !== null} hotkey="o" onPress={() => update($, expanded, x => !x)}>
          {n} question{n === 1 ? '' : 's'} waiting in other sessions {isOpen ? '▾' : '▸'}
        </Button>,
      )
      if (isOpen) {
        for (const p of elsewhere) {
          rows.push(
            <Button
              key={`pick-${keyOf(p)}`}
              plain
              onPress={async () => {
                await update($, shown, () => keyOf(p))
                await update($, expanded, () => false)
              }}
            >
              {'  '}
              {p.address}
              <Text dimColor>
                {'  '}
                {p.form.title ?? p.form.questions[0]?.question ?? ''} · {ago(p.form.askedAt, now)}
              </Text>
            </Button>,
          )
        }
      }
    }
    if (said !== null) {
      rows.push(
        <Text key="said" color={said.isError ? 'error' : 'success'} wrap="wrap">
          {said.text}
        </Text>,
      )
    }
    if (problem !== null) rows.push(<Text key="trouble" dimColor wrap="truncate-end">Fleetlayer: {problem}</Text>)
    return (
      <Box flexDirection="column" borderStyle="round" borderColor="subtle" paddingX={1}>
        {rows}
      </Box>
    )
  })
}
