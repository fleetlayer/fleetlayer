# Group sessions by project

With a few dozen agents running, one long list gets hard to scan. Tell each machine which folders (or tab names) belong
to which project, and every session lands under its project's heading: on the dashboard's Sessions page, and in herdr's sidebar
on builds that draw group headings. Sessions in no project's folders go under **Other**. It works whatever session
manager a session runs in (herdr, Rex, tmux) or none (a plain terminal).

## List your projects

In each machine's `node.yaml`, list the projects in the order you want their headings, each with the folders its
sessions work in:

```yaml
projects:
  - name: VisualCI
    folders: ["~/code/visualci*"]
  - name: Fleetlayer + Quietdeck
    folders: ["~/code/fleetlayer*", "~/code/quietdeck"]
  - name: DocSpring
    folders: ["~/code/docspring", "~/code/docspring-*"]
```

- A folder pattern holds a session when it matches the session's folder or any folder above it, so `~/code/docspring`
  takes `~/code/docspring/app` too. `*` matches anything, and `~` is the node's home.
- A session goes under the **first** project that holds its folder. The rest are under **Other**, always last.
### When folders aren't enough

Sessions for different projects sometimes work in the same folder (two products built from one checkout, or agents
that all start in `~/code`). Give those projects `tabs:` patterns, matched against the session's tab name:

```yaml
projects:
  - name: Talira
    tabs: ["talira*"]
  - name: VisualCI
    tabs: ["visualci*"]
    folders: ["~/code/visualci*"]
  - name: DocSpring
    tabs: ["ds *"]
    folders: ["~/code/docspring"]
```

- Tabs are checked **before** any folder: a session goes under the first project whose tabs match its tab name, and
  only if none does, under the first project whose folders hold its folder. So a `talira worker` tab in
  `~/code/docspring` lands under Talira.
- `*` matches anything, and the rest must match exactly, case and spaces included: `ds *` takes `ds billing` but not
  `dsbilling` or `DS billing`. Add both spellings if your tabs vary.
- A project can have tabs, folders or both.
- A session's tab name can change (a session renamed in herdr): its project follows, unless you placed it yourself.

### Spelling

- Spell each project the same way on every machine: lists that merge machines (the dashboard) put sessions with the
  same name under one heading, in the first machine's order.

Restart the node to pick up the change (`fleetlayer-node install` again, or restart its service). With no `projects:`,
nothing is grouped and every list looks as it did before.

## Move a session to another project

A session in the wrong place goes where you put it, and stays there through restarts:

- **In herdr**, right-click the session and choose **Move to group…** (on builds with group headings), or set the
  token yourself (`herdr pane report-metadata <pane> --source me --token group=<project>`). The node keeps that as your
  choice, and every other view follows.
- **Anywhere else**: `fleetlayer session project <tab> <project>`, on the session's own machine. `--clear` puts it
  back under the project its tab or folder gives it.

Your latest choice wins, from either place. A tab or folder rule never moves a session you placed yourself.

Removing a session from its group in herdr (**Remove from group**) isn't kept: the node puts it back under its
project the next time it checks. To keep a session out of every project, move it to **Other**.

## In herdr

The herdr plugin shows each session's project as the pane's `group` token (`herdr pane report-metadata <pane> --token
group=<project>`), and **Other** as no group, which herdr shows under its own "other" heading. Builds that draw group
headings show them in the sidebar's grouped sort; any other herdr keeps the token without showing it, so nothing changes
there. A herdr without pane tokens at all never gets one set. To keep the plugin from setting groups at all, give it
`config: { groups: false }`.

The plugin only ever changes a group it set itself, or gives a group to a pane that has none. A group someone else set
(you, a script, herdr's menu) is never replaced or removed: the plugin reads the pane's group from herdr before each
change and leaves yours alone. A node with no `projects:` never touches herdr's groups at all.

A stock herdr server forgets tokens when it restarts. The node sends every session's project again every five minutes,
so headings come back on their own.

## On the dashboard

The **Sessions** page groups sessions under project headings in your order, with what's waiting on you first in each.
**By state** switches back to grouping by waiting, working, idle and done.

## Under the hood

- Each session's project is `meta.project` in `fleetlayer sessions --json` and the fleet listing, set by its node
  alone. Each node's project order is in its `node.status` reading (`projects`).
- A session manager that can show groups says so in its role (`groups: true`) and gets `_fleetlayer.dev/session/group`
  whenever a session's project changes; a group the person picks there comes back as `chosenProject`
  ([protocol](../protocol.md#project-groups-groups)).
- Choices are kept per session ID in the node's state folder (`~/.local/state/fleetlayer/projects.json`).
