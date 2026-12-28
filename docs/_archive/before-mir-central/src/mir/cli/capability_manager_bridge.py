"""Private object RPC for the capability-manager Python exemption.

Standard input is a socket: one JSON line asks, one answers. What the provider prints goes where
the caller sent standard output and standard error.
"""

import importlib
import json
import os
import sys
from pathlib import Path

METHODS = frozenset({"status", "check", "sync", "update", "finalize", "attest"})


def main():
    requests = os.fdopen(os.dup(0), encoding="utf-8")
    replies = os.fdopen(os.dup(0), "w", encoding="utf-8")
    with open(os.devnull) as null:  # The socket is not the provider's standard input.
        os.dup2(null.fileno(), 0)
    cls = manager = None
    for line in requests:
        try:
            request = json.loads(line)
            if cls is None:
                cls = importlib.import_module("mir.core.capabilities.manager").CapabilityManager
            op = request["op"]
            args, kwargs = request.get("args", []), request.get("kwargs", {})
            for key in request.get("path_args", []):
                args[key] = Path(args[key])
            for key in request.get("path_kwargs", []):
                kwargs[key] = Path(kwargs[key])
            value = None
            if op == "initialize":
                if manager is not None:
                    raise RuntimeError("manager already initialized")
                manager = cls(*args, **kwargs)
            elif op == "call":
                method = request["method"]
                if method not in METHODS:
                    raise ValueError("manager method is not public: " + method)
                value = getattr(manager, method)(*args, **kwargs)
            elif op != "import":
                raise ValueError("unknown manager operation: " + op)
            response = {"value": value, "error": None}
        except BaseException as exc:
            error = {"class": type(exc).__name__, "message": str(exc),
                     "mro": [c.__module__ + "." + c.__qualname__ for c in type(exc).__mro__]}
            response = {"value": None, "error": error}
        sys.stdout.flush()
        sys.stderr.flush()
        # A console of before asks for the member `events`.
        replies.write(json.dumps(dict(response, events=[])) + "\n")
        replies.flush()
    os._exit(0)  # Replies are flushed; provider threads cannot hold shutdown open.


if __name__ == "__main__":
    main()
