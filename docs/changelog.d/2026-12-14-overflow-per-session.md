- **You choose which sessions may use the overflow account.** None may by default. `fleetlayer session overflow
  <session> on` lets one carry on on it once every other Claude account is spent, and `off` stops it.
  `usage.overflow.sessions: all` in the control plane's settings lets every session. Turning it on is `spend` on the
  session, a new verb that's asked of you each time unless an `ask:` rule of yours covers that agent and session (then
  it sets the hold) or you opened a role window. Sessions in `untrusted:` never get it. Each machine hears its own choice from the control plane (`claude.overflow_sessions`, which
  no node may publish). Its coordinator opens the released overflow account only to those sessions, and the account
  rotator (0.11.0) treats it as having room whatever its own week reads. Before, a released overflow account still
  read as spent, so no session ever moved to it. `usage.pause.overflow_spends` is gone: a chosen session keeps running
  on the overflow account whatever its tier.
