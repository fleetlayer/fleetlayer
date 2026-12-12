## One ChatGPT sign-in for Codex on many machines: `codex logout` signs them all out

**What it is:** a ChatGPT (Plus or Pro) sign-in for Codex can't simply be copied to several machines. Its refresh
token works once, so the first machine to refresh signs the others out. Copying only the access token works: Codex runs
on an access token with no refresh token, and never tries to refresh it. That held on Codex 0.172 and 0.177, through
`codex exec` and the app-server, even with `last_refresh` set nine days back. The token lasts about ten days, and a
refresh by whoever holds the refresh token doesn't cancel the access tokens handed out before. The catch:
`codex logout` revokes the token it signs out. With no refresh token it revokes the access token, which every machine
shares, so one `codex logout` signs every machine out.

**How it was solved:** the AI auth hub signs in through Codex's app-server (`account/login/start` with
`chatgptDeviceCode`) in a `CODEX_HOME` of its own, with `cli_auth_credentials_store = "file"`. The person enters the
code at OpenAI. The hub renews through Codex (`account/read` with `refreshToken: true`) once the token has under seven
days left. Machines get `auth.json` with an empty `refresh_token`. A machine signs out by deleting `auth.json`, never
with `codex logout`. A running daemon keeps its old token, which still works, and reads `auth.json` again on a 401.

**Where it lives now:** `plugins/ai-auth/src/chatgpt.rs` (the hub) and `codex.rs` (the machines), the "Codex
sign-ins" section of `docs/plugins/ai-auth.md`, and the `fleetlayer-ai-accounts` skill. It belongs in the AI accounts
guide, as the Codex half of "why sign-ins break when they're shared".
