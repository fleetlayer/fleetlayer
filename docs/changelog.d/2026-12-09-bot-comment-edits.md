- **A bot rewriting its comment no longer wakes a pull request's subscribers.** A bot's edit of a comment on an issue
  or pull request (a CI or review bot keeping its status comment current) reaches a subscription only with
  `fleetlayer subscribe --bot-edits`; its new comments, and a person editing its comment, come as before. The edit is
  still stored on the channel ([Events](../events.md)).
