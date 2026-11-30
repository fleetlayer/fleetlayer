#!/usr/bin/env python3
# A Fleetlayer webhook parser for Gatus's custom alerts (Apache-2.0, part of Fleetlayer).
#
# Gatus sends whatever body its `custom` alerting provider is given. Give it this one:
#
#   alerting:
#     custom:
#       url: "https://hooks.example.com/hooks/<id>/<secret>"
#       method: POST
#       body: |
#         {"endpoint": "[ENDPOINT_NAME]", "group": "[ENDPOINT_GROUP]", "status": "[ALERT_TRIGGERED_OR_RESOLVED]",
#          "description": "[ALERT_DESCRIPTION]", "url": "[ENDPOINT_URL]", "errors": "[RESULT_ERRORS]"}
#
# Each alert becomes one event about the endpoint, so an owner subscribes with `--subject <endpoint name>`. No repeat
# key: Gatus sends each alert once, and a key like "<name>:TRIGGERED" would drop the endpoint's next outage too. Test it: fleetlayer endpoint parser test gatus.py gatus-sample.json
import json
import sys

delivery = json.load(sys.stdin)
body = delivery["body"]
if not isinstance(body, dict) or "endpoint" not in body:
    sys.exit(0)  # not a Gatus alert: print nothing, and the delivery is dropped

name = body["endpoint"]
status = body.get("status", "TRIGGERED").upper()
word = "is down" if status == "TRIGGERED" else "is back"
summary = f"[{status}] {name} {word}"
if body.get("description"):
    summary += f": {body['description']}"
if body.get("errors") and status == "TRIGGERED":
    summary += f" ({body['errors']})"

print(json.dumps({
    "summary": summary,
    "subject": name,
    "kind": "gatus." + status.lower(),
    "body": {k: body.get(k) for k in ("endpoint", "group", "status", "url")},
}))
