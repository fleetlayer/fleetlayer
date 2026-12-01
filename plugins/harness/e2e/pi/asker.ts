// Part of Fleetlayer (Apache-2.0).
// Test extension for the pi shim scenario: /ask a select, /sure a confirm, /branch an input; each writes what came back.
import * as fs from "node:fs";
const out = (s: string) => fs.appendFileSync(process.env.FL_E2E_OUT || "/tmp/fl-e2e-pi.log", s + "\n");
export default function (pi: any) {
  pi.registerCommand("ask", { description: "ask", handler: async (_a: any, ctx: any) => {
    out("select -> " + JSON.stringify(await ctx.ui.select("Which colour?", ["Red", "Blue", "Green"])));
  }});
  pi.registerCommand("sure", { description: "sure", handler: async (_a: any, ctx: any) => {
    out("confirm -> " + JSON.stringify(await ctx.ui.confirm("Delete build?", "rm -rf build")));
  }});
  pi.registerCommand("branch", { description: "branch", handler: async (_a: any, ctx: any) => {
    out("input -> " + JSON.stringify(await ctx.ui.input("Branch name?", "feature/...")));
  }});
}
