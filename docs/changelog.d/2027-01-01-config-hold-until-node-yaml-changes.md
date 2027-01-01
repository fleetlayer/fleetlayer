- **A bad node.yaml no longer holds every new build.** When an update's trial fails because no build can read the
  node's node.yaml, the build is held only until node.yaml changes. Fix the file and the next update check takes the
  build again. Before, each newer build failed on the same file and was held in turn. `fleetlayer-node retry-updates`
  clears every hold once you've fixed what made a build fail.
