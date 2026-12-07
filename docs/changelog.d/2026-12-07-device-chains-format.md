- **Device chains: the format (sc-9493, first step).** A device chain lists one person's devices and machines. Its
  links are signed on that person's own devices, or by an admin of the plane root, and the plane stores them but
  can't make one. This first step is the format and its checks (`fleetlayer_plane::chain`), with vectors the phone app
  checks too. The control plane doesn't take chains yet. See [Device chains](device-chains.md).
