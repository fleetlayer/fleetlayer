## A passphrase-sealed age file opens on one machine and "wrong passphrase" on another

- **What it is:** age's passphrase recipient (scrypt) picks its work factor by timing scrypt on the sealing machine
  (about a second), and its opener refuses any file sealed above what it measures on the opening machine, at that
  moment, plus 4 (16 times the work). A file sealed on a fast Mac can be refused on a Raspberry Pi, an old phone, a
  heavily loaded box, or by a debug build, which runs scrypt far slower. The error is `ExcessiveWork`, which an
  application that maps every decrypt error to one message reports as a wrong passphrase. Measured with r=8, p=1: a
  Raspberry Pi 4 takes 2.7 s at 2^18, 5.4 s at 2^19 and 10.9 s at 2^20; an M2 Pro takes 0.5 s, 1.0 s and 2.3 s, and
  seals at about 2^19 by default. Memory is 2^(n+10) bytes: 2 GiB at 2^21, more than a 4 GB Pi can spare at 2^22.
- **How it was solved:** seal at a fixed factor chosen for the slowest machine you support
  (`scrypt::Recipient::set_work_factor`, 2^18 here); open with a fixed floor for the ceiling high enough for every file
  sealed by timing before (`scrypt::Identity::set_max_work_factor`, the larger of 2^21 and age's own measure); and give
  `ExcessiveWork` its own message, naming the work the file asks for and the most this machine will spend. Tests that
  open files a release build sealed should build scrypt, salsa20 and pbkdf2 optimised in the dev profile.
- **Where it lives now:** `seal_device_key` and `open_device_key` in `crates/fleetlayer-cli/src/plane_root.rs`, and
  docs/plane-root.md. The guide: moving a fleet's admin device to another machine.
