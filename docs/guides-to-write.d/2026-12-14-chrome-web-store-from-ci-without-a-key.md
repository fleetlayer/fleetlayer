## Publishing a Chrome extension from CI with no stored key

**What it is:** the Chrome Web Store's own guide for uploading from CI has you create an OAuth client, approve a
consent screen and keep a refresh token in CI. That token is long-lived and tied to a person's Google account. And
agents can't click through the developer dashboard for you: Chrome keeps every extension's debugger off Web Store
pages (`Page.navigate: Not allowed`), so a browser-driving agent can't reach it either.

**How it was solved:**
- The store's API (v2) accepts a service account. A publisher can add one, under **Account** in the developer
  dashboard, and it can act for every item of that publisher.
- Its access token can come from impersonation, so GitHub Actions gets it through workload identity federation
  (`google-github-actions/auth` with `token_format: access_token` and the `chromewebstore` scope). There's no key file.
- The provider's condition checks the token's claims: the repository's and owner's numeric IDs, the environment, a tag
  ref, and `job_workflow_ref` starting with the release workflow at `refs/tags/v`. A GitHub environment's "only v*
  tags" rule alone isn't enough: Google never sees it, and any workflow file can name the environment. Numeric IDs
  stop a renamed or recreated repository from inheriting the trust.
- The upload is `POST /upload/v2/publishers/<publisher>/items/<item>:upload` with the zip as the body. When it says
  `IN_PROGRESS`, poll `:fetchStatus` until `lastAsyncUploadState` is `SUCCEEDED`. Then `POST :publish` submits it for
  review. The manifest's version must be higher than the store's.
- The listing's text, screenshots and privacy answers aren't in the API: those stay manual.

**Where it lives now:** `apps/chrome/scripts/store-publish.mjs`, the `chrome-store` job in
`.github/workflows/release.yml`, and `docs/chrome.md` ("Publishing to the Chrome Web Store").
