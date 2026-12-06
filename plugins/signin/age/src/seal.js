// Fleetlayer's put form (plugins/signin): seals a put to a node's two keys as the node's own seal_nested does, the
// post-quantum recipient inside and the node's X25519 key outside, armoured.
import { Encrypter, armor } from "age-encryption";

globalThis.fleetlayerSeal = async (x25519, pq, plain) => {
  const inner = new Encrypter();
  inner.addRecipient(pq);
  const sealedInside = await inner.encrypt(plain);
  const outer = new Encrypter();
  outer.addRecipient(x25519);
  return armor.encode(await outer.encrypt(sealedInside));
};
