jq -n --rawfile html page.html '[
  {version: "1.0", createSurface: {surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
  {version: "1.0", updateComponents: {surfaceId: "fleet", components: [{id: "root", component: "ScriptPage", html: $html}]}},
  {version: "1.0", updateDataModel: {surfaceId: "fleet", path: "/composedAt", value: (now | todate)}}
]' > brief.json
