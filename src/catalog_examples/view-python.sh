python3 -I - <<'PY'
import datetime, json
now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
json.dump([
    {"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
    {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [{"id": "root", "component": "ScriptPage", "html": open("page.html", encoding="utf-8").read()}]}},
    {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": now}},
], open("brief.json", "w", encoding="utf-8"))
PY
