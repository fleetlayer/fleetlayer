- **Removing a page's share ends its edit and chat shares too** (security, sc-10890). `fleetlayer-control shares remove`
  ended only the `read` share it named, so the person could still change the page and ask its agent. It now ends them
  as every other way of ending a share does, an edit or chat share opens nothing without a live `read` share from the
  same sharer beside it, and removing a person from the tenant ends every share to them and by them (inviting them
  back used to bring those back). Migration 0122 ends the rows left behind on existing planes.
