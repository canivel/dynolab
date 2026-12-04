"""`python -m dyno.models`: the model types this runtime loads, as JSON. build.sh writes it into the app bundle,
where the model lists read it."""
import json

from . import supported_types

print(json.dumps(supported_types()))
