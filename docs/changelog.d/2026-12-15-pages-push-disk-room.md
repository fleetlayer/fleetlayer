- **A pages push checks for disk room first.** Before it asks for any file, the node that hosts the space checks that
  the files it's about to receive would leave 1 GB free on its disk, as an upload to a shared folder does. If not, it
  refuses and says how much room is free and how much the push needs. A run of big pushes can no longer fill
  the node's disk.
