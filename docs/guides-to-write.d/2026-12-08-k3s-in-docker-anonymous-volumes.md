## `docker rm -v` can leave k3s-in-Docker's anonymous volumes behind

- **What it is:** test scripts that run k3s in Docker (and an S3 server) remove their containers with `docker rm -f`,
  but k3s's image declares several volumes, and each run left about nine anonymous volumes on a shared build box. Even
  `-v` didn't always take them.
- **How it was solved:** the cleanup notes each container's volume mounts (`docker inspect -f '{{range .Mounts}}…'`)
  before removing it with `rm -f -v`, then removes those volumes by name (`scripts/cells-e2e`,
  `scripts/cells-policy-test`). Check with `docker volume ls -f dangling=true` after a run.
- **Where it lives now:** those scripts. The guide: running throwaway Kubernetes clusters on a shared build machine.
