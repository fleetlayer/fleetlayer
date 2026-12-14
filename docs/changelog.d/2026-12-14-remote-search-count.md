- **A search of another node's transcripts says what its count means.** There, `searched` counts only the transcripts
  behind the hits you may read, so a search with no hits read "0 transcripts searched", as if nothing had been
  searched. The CLI now says "0 transcripts you may read had hits", and the answer carries `readableOnly`.
