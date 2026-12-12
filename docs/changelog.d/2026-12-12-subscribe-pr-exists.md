- **`fleetlayer subscribe ci --pr` refuses a pull request the repository doesn't have.** It takes the repository from
  the folder you run it in, so run from another repository's checkout it used to wait in silence for events that
  never came. Now it names the repository it looked in and stops.
