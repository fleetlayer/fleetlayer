- **The phone's badge follows Needs you, wherever you answer.** Answer a question, decide a request or snooze an item
  on the dashboard or in a terminal, and the app icon's number on your iPhone changes within seconds. It clears when
  nothing waits. Whenever a person's Needs you count changes, the control plane sends their phone a silent badge
  update. It's sealed like a notification and goes through the push relay's new `POST /v1/badge`. Only apps that say
  they open badge updates get them. The push relay must be upgraded for them to arrive. Until then it answers 404, and the
  badge changes only with notifications, as before.
