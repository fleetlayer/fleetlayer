- **Long messages to the Antigravity CLI are sent.** agy shows a pasted message as one marker that counts its
  characters (`[Pasted text #1 1542 chars]`), where Claude Code counts its lines. The node didn't recognise that
  marker, so it left a long message in agy's input box without pressing Enter. It now checks the marker's count
  against what it pasted, then presses Enter (sc-13053).
