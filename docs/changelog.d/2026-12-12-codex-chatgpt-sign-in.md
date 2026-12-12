- **The AI auth hub shares your ChatGPT plan with Codex on every machine.** Choose "ChatGPT sign-in" under Add Codex
  account, then enter the code it shows at OpenAI. The hub keeps the sign-in and is the only thing that renews it. Each
  machine with `codex: true` gets an access token with no refresh token, so no machine can sign the others out. The
  hub renews the token a week before it ends, and the machines get the new one by themselves.
