- **`fleetlayer secrets run --wait` holds through a control plane restart** (sc-12441). A run waiting for its person's
  approval stopped with "closed the connection before answering" when the control plane restarted (a deploy cuts
  every stream through it), though the request was still open. It now says the stream dropped, keeps waiting and asks
  again, until its `--wait` is over.
