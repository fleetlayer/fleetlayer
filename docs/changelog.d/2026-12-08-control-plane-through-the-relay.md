- **A control plane can be reached through the relay** (sc-11018). `fleetlayer-control relay claim` gets its name
  (`<label>.fleetlayer.link`), and `tls.relay` in `control.yaml` keeps a tunnel open to the relay that carries the
  name's connections to the control plane's own TLS listener. `/healthz` shows the tunnel and reports the plane
  degraded after ten minutes without it ([The relay](relay.md)).
