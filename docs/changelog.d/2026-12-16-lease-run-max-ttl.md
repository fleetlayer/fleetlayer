- **`fleetlayer lease run` keeps its lease while the command runs, up to the kind's `max_ttl` (sc-13055).** A test
  run under `lease run` lost its build machine at the kind's usual two-hour ttl while the tests were still running, so
  another build could be given the same machine. `lease run` now asks for the kind's `max_ttl`, since its lease ends
  with the command anyway. It warns on stderr ten minutes before that limit, and again if the lease ends with the
  command still running. `--ttl` still sets a shorter limit.
