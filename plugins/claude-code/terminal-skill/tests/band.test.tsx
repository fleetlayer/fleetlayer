import { expect, test } from 'claude-code/testing'
import type { TestBody } from 'claude-code/testing'

import { ago, current, lines, outcome } from '../hooks/register'
import type { Pending } from '../types'

const form = (id: string, questions: Pending['form']['questions'], title?: string) => ({
  id,
  version: 1,
  title,
  askedAt: '2026-12-07T01:00:00Z',
  questions,
})

const mine: Pending = {
  sessionId: 's-me',
  node: 'agents',
  tab: 'cc plugin',
  address: 'cc plugin@agents',
  mine: true,
  form: form('q_9', [
    {
      header: 'Answers',
      question: 'Who is answering?',
      kind: 'one',
      options: [{ label: 'Touch ID' }, { label: 'Passkey' }, { label: 'The terminal' }],
      recommended: 0,
    },
  ], 'Who answers'),
}

const other = (n: number): Pending => ({
  sessionId: `s-${n}`,
  node: 'laptop',
  tab: `web ${n}`,
  address: `web ${n}@laptop`,
  mine: false,
  form: form(`q_${n}`, [
    { question: 'Ship it?', kind: 'yesNo', options: [{ label: 'Yes' }, { label: 'No' }] },
    { question: 'Which region first?', kind: 'text' },
  ]),
})

const BAND = {
  plugin: 'fleetlayer-terminal',
  component: 'AbovePrompt',
  props: {
    hasSurvey: false,
    isCollapsed: false,
    isWorking: false,
    maxRows: 30,
    bodyColumns: 100,
    scroll: { offset: 0, bodyRows: 30 },
    view: {},
  },
} as const

/** The questions the follow command would have listed; every other value as the kit keeps it. */
const seed = (on: Parameters<TestBody>[1], list: Pending[], sent?: { key: string; text: string; isError: boolean }) => {
  on('clock.now', () => ({ value: Date.parse('2026-12-07T01:12:00Z') }))
  on('state.get', (_, e, next) =>
    e.plugin === 'fleetlayer-terminal' && e.key === 'pending'
      ? { value: { value: list, version: 1 } }
      : sent && e.plugin === 'fleetlayer-terminal' && e.key === 'sent'
        ? { value: { value: sent, version: 1 } }
        : next(e),
  )
}

test('this session’s question is a card that answers from the terminal', async ($, on) => {
  seed(on, [mine, other(1), other(2)])
  const ran: (readonly string[])[] = []
  on('process.hookEnv', () => ({ value: { CLAUDE_CODE_SESSION_ID: 's-me' } }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return {
      value: {
        exitCode: 0,
        stdout: JSON.stringify({ said: 'Answered q_9.', form: { taken: true } }),
        stderr: '',
        isStdoutTruncated: false,
        isStderrTruncated: false,
      },
    }
  })
  for (const surface of ['terminal', 'desktop'] as const) {
    ran.length = 0
    const ui = await $.ui.mount({ ...BAND, surface })
    expect((await ui.find({ type: 'Text', text: /Who is answering\?/ }))?.text).toBe('Who is answering?')
    expect((await ui.find({ key: 'option-0' }))?.text).toContain('Touch ID')
    expect((await ui.find({ type: 'Text', text: /q_9 · 12m/ }))?.text).toContain('q_9 · 12m')
    expect((await ui.find({ key: 'option-0' }))?.text).toContain('(recommended)')
    expect((await ui.find({ key: 'option-1' }))?.text).not.toContain('(recommended)')
    expect((await ui.find({ key: 'others' }))?.text).toContain('2 questions waiting in other sessions')
    await ui.press({ key: 'option-2' })
    expect(ran).toHaveLength(1)
    expect(ran[0]).toEqual([
      'fleetlayer', '--json', 'ask', 'answer', 's-me@agents', 'q_9', '--version', '1', '--answers', '[{"chosen":[2]}]',
    ])
    expect((await ui.find({ type: 'Text', text: /Answered q_9/ }))?.props.color).toBe('success')
    await ui.unmount()
  }
})

test('another session’s question opens from the list, one question at a time', async ($, on) => {
  seed(on, [mine, other(1)])
  const ran: (readonly string[])[] = []
  on('process.hookEnv', () => ({ value: {} }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return {
      value: {
        exitCode: 0,
        stdout: JSON.stringify({ said: 'Not taken: already answered.', form: { taken: false } }),
        stderr: '',
        isStdoutTruncated: false,
        isStderrTruncated: false,
      },
    }
  })
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  await ui.press({ key: 'others' })
  await ui.press({ key: 'pick-s-1 q_1' })
  expect((await ui.find({ type: 'Text', text: /Ship it\?/ }))?.text).toBe('Ship it?')
  expect((await ui.find({ type: 'Text', text: /1 of 2/ }))?.text).toContain('1 of 2')
  await ui.press({ key: 'option-0' })
  expect(ran).toHaveLength(0)
  expect((await ui.find({ type: 'Text', text: /Which region first\?/ }))?.text).toBe('Which region first?')
  await ui.input({ key: 'words-s-1 q_1 v1-1', text: 'eu' })
  expect(ran[0]?.at(-1)).toBe('[{"chosen":[0]},{"text":"eu"}]')
  expect((await ui.find({ type: 'Text', text: /Not taken/ }))?.props.color).toBe('error')
  await ui.press({ key: 'back' })
  expect((await ui.find({ type: 'Text', text: /Who is answering\?/ }))?.text).toBe('Who is answering?')
  await ui.unmount()
})

test('with no questions the band shows nothing of its own', async ($, on) => {
  seed(on, [])
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect(await ui.find({ key: 'others' })).toBeUndefined()
  expect(await ui.find({ type: 'Text', text: /question/ })).toBeUndefined()
  await ui.unmount()
})

test('only other sessions’ questions: one line, no card', async ($, on) => {
  seed(on, [other(1)])
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect((await ui.find({ key: 'others' }))?.text).toContain('1 question waiting in other sessions')
  expect(await ui.find({ key: 'option-0' })).toBeUndefined()
  await ui.unmount()
})

test('lines, ages and the card’s pick', async () => {
  expect(lines('', '{"a":1}\n{"b"')).toEqual([['{"a":1}'], '{"b"'])
  expect(lines('{"b"', ':2}\n')).toEqual([['{"b":2}'], ''])
  const at = Date.parse('2026-12-07T01:00:00Z')
  expect(ago('2026-12-07T01:00:00Z', at + 30_000)).toBe('now')
  expect(ago('2026-12-07T01:00:00Z', at + 5 * 60_000)).toBe('5m')
  expect(ago('2026-12-07T01:00:00Z', at + 3 * 3_600_000)).toBe('3h')
  expect(ago(undefined, at)).toBe('')
  expect(current([other(1), mine], null)?.form.id).toBe('q_9')
  expect(current([other(1), mine], 's-1 q_1')?.form.id).toBe('q_1')
  expect(current([other(1)], 'gone')).toBeNull()
})

test('a step is one key: d for Done, with a box beside it for anything else (sc-10984, q_37; Nathan, 9 Dec)', async ($, on) => {
  const step: Pending = {
    ...mine,
    form: form('q_7', [{ question: 'Create the deploy key and paste it into the vault', kind: 'done', options: [{ label: 'Done' }] }]),
  }
  seed(on, [step])
  const ran: (readonly string[])[] = []
  on('process.hookEnv', () => ({ value: {} }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return {
      value: {
        exitCode: 0,
        stdout: JSON.stringify({ said: 'Answered q_7.', form: { taken: true } }),
        stderr: '',
        isStdoutTruncated: false,
        isStderrTruncated: false,
      },
    }
  })
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect(await ui.find({ key: 'option-0' })).toBeUndefined()
  expect((await ui.find({ key: 'done' }))?.text).toContain('Done')
  await ui.press({ key: 'done' })
  expect(ran[0]?.at(-1)).toBe('[{"chosen":[0]}]')
  await ui.unmount()

  ran.length = 0
  const again = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect(await again.find({ key: 'note' })).toBeUndefined()
  await again.input({ key: 'words-s-me q_7 v1-0', text: 'the console is down' })
  expect(ran[0]?.at(-1)).toBe('[{"text":"the console is down"}]')
  await again.unmount()
})

const reply = (stdout: object, exitCode = 0) => ({
  value: { exitCode, stdout: JSON.stringify(stdout), stderr: '', isStdoutTruncated: false, isStderrTruncated: false },
})

test('a question whose session has ended says answering resumes it, and shows the note', async ($, on) => {
  const note = 'Its session had ended: answering resumed it (cc plugin), with your answer as its first message.'
  seed(on, [{ ...mine, ended: '2026-12-07T01:05:00Z' }])
  const ran: (readonly string[])[] = []
  on('process.hookEnv', () => ({ value: {} }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return reply({ said: `Answered q_9. ${note}`, form: { taken: true, note } })
  })
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect((await ui.find({ type: 'Text', text: /has ended/ }))?.text).toBe('This session has ended: answering resumes it.')
  await ui.press({ key: 'option-0' })
  expect(ran[0]?.at(-1)).toBe('[{"chosen":[0]}]')
  expect((await ui.find({ type: 'Text', text: /^Answered q_9/ }))?.text).toBe(`Answered q_9. ${note}`)
  await ui.unmount()
})

test('a live session’s question has no ended line', async ($, on) => {
  seed(on, [mine])
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect(await ui.find({ type: 'Text', text: /has ended/ })).toBeUndefined()
  await ui.unmount()
})

test('x dismisses the question, on the second press', async ($, on) => {
  seed(on, [mine])
  const ran: (readonly string[])[] = []
  on('process.hookEnv', () => ({ value: {} }))
  on('process.run', (_, e) => {
    ran.push(e.argv)
    return reply({ said: 'Dismissed.', form: { taken: true } })
  })
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect((await ui.find({ key: 'dismiss' }))?.props.hotkey).toBe('x')
  await ui.press({ key: 'dismiss' })
  expect(ran).toHaveLength(0)
  expect((await ui.find({ key: 'dismiss' }))?.text).toContain('Press x again')
  await ui.press({ key: 'dismiss' })
  expect(ran).toEqual([['fleetlayer', '--json', 'ask', 'answer', 's-me@agents', 'q_9', '--version', '1', '--dismiss']])
  expect((await ui.find({ type: 'Text', text: /^Dismissed/ }))?.props.color).toBe('success')
  await ui.unmount()
})

test('what happened stays in the band after its question has gone', async ($, on) => {
  seed(on, [], { key: 's-me q_9 v1', text: 'Answered q_9. It resumed.', isError: false })
  const ui = await $.ui.mount({ ...BAND, surface: 'terminal' })
  expect((await ui.find({ type: 'Text', text: /It resumed/ }))?.text).toBe('Answered q_9. It resumed.')
  await ui.unmount()
})

test('an answer’s outcome carries its note', async () => {
  expect(outcome('{"said":"Answered q_1. Resumed.","form":{"taken":true,"note":"Resumed."}}')).toEqual({
    text: 'Answered q_1. Resumed.',
    taken: true,
  })
  expect(outcome('{"form":{"taken":true,"note":"Resumed."}}')).toEqual({ text: 'Sent. Resumed.', taken: true })
  expect(outcome('{"said":"Answered q_1.","form":{"taken":true,"note":"Resumed."}}')?.text).toBe('Answered q_1. Resumed.')
  expect(outcome('{"said":"Not taken: dismissed.","form":{"taken":false}}')).toEqual({
    text: 'Not taken: dismissed.',
    taken: false,
  })
  expect(outcome('nope')).toBeNull()
})
