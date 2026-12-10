- **The questions plugin's rule is smaller** (sc-12302). Since a resume under a session's own tab stopped needing
  `close` and `read` of it, the plugin needs only `start` and `message` of its node's sessions to resume one with an
  answer. The [questions](plugins/questions.md#setup) setup rule now says `can: [start, message]`.
