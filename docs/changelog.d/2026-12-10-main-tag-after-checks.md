- **The push relay's `:main` image tag moves only after its checks** (sc-11790): it was pushed along with `:<commit>`,
  before the smoke test, the scan and signing. Now the push relay, the demo and the relay images take `:main` last, and
  only while their commit is main's newest for what they're built from, so a re-run or a late run never moves it back.
