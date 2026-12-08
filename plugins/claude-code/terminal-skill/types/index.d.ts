/** One question form waiting for a person, as `fleetlayer ask pending --json` lists it. */
export type Pending = {
  sessionId: string
  node: string
  tab: string | null
  /** `<tab>@<node>`, or the session ID where it has no tab. */
  address: string
  /** Asked by this session. */
  mine: boolean
  /** When the asking session ended, if it has: its question stays open, and answering it resumes the session. */
  ended?: string
  form: Form
}

export type Form = {
  id: string
  version: number
  title?: string
  priority?: 'low' | 'normal' | 'high'
  /** The one person who may answer it. */
  to?: string
  askedAt?: string
  questions: Question[]
}

export type Question = {
  header?: string
  question: string
  /** `done`: a step for the person: Done (`d`), or a note (`n`). */
  kind: 'one' | 'many' | 'yesNo' | 'text' | 'done'
  options?: { label: string; description?: string }[]
  /** The option recommended, by index from 0. */
  recommended?: number
  /** Whether an answer in the person's own words is taken (true by default). */
  other?: boolean
}

/** One question's answer, as the control plane takes it. */
export type Answer = { chosen?: number[]; text?: string }

/** What the person has picked so far on the form shown, by form ID and version. */
/** `noting`: a step's "Can't do it yet" was pressed, so its box for a note shows. */
export type Draft = { key: string; step: number; answers: Answer[]; noting?: boolean }

declare module 'claude-code' {
  interface PluginState {
    'fleetlayer-terminal': {
      pending: Pending[]
      trouble: string | null
      /** The form in the card (`<sessionId> <formId>`); null for this session's first. */
      shown: string | null
      expanded: boolean
      draft: Draft | null
      /** What happened to the last answer sent from here. */
      sent: { key: string; text: string; isError: boolean } | null
      /** The form whose Dismiss was pressed once: a second press dismisses it. */
      dismissing: string | null
    }
  }
}
