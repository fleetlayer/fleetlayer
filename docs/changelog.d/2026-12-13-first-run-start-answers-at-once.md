- **Under tmux, starting a session on a computer where Claude Code has never run now stops within a second or two and
  says why** (sc-12519). Claude Code shows its theme picker and sign-in before it takes input, and it registers no
  session until someone gets past them. The tmux plugin waited a full minute for that, and then the node waited for the
  session to be listed, so Start took 76 seconds and then wrongly said the session had started. The refusal now names
  the screen and what to do, and the tmux window stays open so someone at the computer can finish setup there. Under
  herdr it already worked this way.
