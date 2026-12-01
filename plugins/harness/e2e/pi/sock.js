// One request line to a pi shim's socket, printing its answer line; with `watch`, the first state line instead.
// Usage: node sock.js <socket> '<json>' | node sock.js <socket> watch. Part of Fleetlayer (Apache-2.0).
const net = require("net");
const [socket, line] = process.argv.slice(2);
const c = net.createConnection(socket, () => c.write((line === "watch" ? '{"type":"watch"}' : line) + "\n"));
let buf = "";
c.on("data", (d) => {
  buf += d;
  const i = buf.indexOf("\n");
  if (i >= 0) {
    console.log(buf.slice(0, i));
    process.exit(0);
  }
});
c.on("error", (e) => {
  console.log("ERR " + e.message);
  process.exit(1);
});
setTimeout(() => {
  console.log("TIMEOUT");
  process.exit(1);
}, 8000);
