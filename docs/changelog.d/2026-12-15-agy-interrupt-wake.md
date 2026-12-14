- **An interrupted Antigravity CLI session takes messages again.** An interrupt ends agy's turn without its Stop
  hook, so the plugin kept waiting for that hook and held every message sent afterwards. The node now tells the plugin
  when the terminal showed the session going idle. A session idle since after its last model call gets the message
  typed in, and the messages held for it go in when that new turn ends (sc-12993).
