- **`audit verify` no longer reports a missing tile while a publish runs beside it.** verify listed a partial tile's
  wider copy and then read it, and a publish could write a wider one and remove that copy in between. verify now
  lists the folder again, since a publish always writes the wider copy before it removes the narrower one (sc-13298).
