- **The fleet listing says when the account rotation last moved a session.** Each session in `GET /v1/fleet` that the
  rotation moved carries `moved: {at, by}`. The apps use it to show the move.
