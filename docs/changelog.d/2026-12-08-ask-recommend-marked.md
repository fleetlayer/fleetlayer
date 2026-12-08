- **An agent marks the option it recommends, never numbers it** (questions plugin). `--recommend` counted options from
  1 while a form's `recommended` counted from 0, so an agent that wrote `"recommended": 1` for the first option showed
  Recommended on the second. In a form (`fleetlayer ask --form`, the MCP `ask` tool's `form`) the option now carries
  it, `{"label": "eu", "recommended": true}`, and a numbered `recommended` is refused with how to write it.
  `--recommend <n>` still counts from 1. What a form stores for the apps is unchanged.
  `--recommend 1` on a yes-or-no question marks Yes, as before (`ask_form` writes out its Yes and No).
