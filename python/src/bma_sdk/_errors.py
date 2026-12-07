from __future__ import annotations

from typing import Optional

from anthropic import APIStatusError


def error_code(error: BaseException) -> Optional[str]:
    """BMA's reason for an API error (`error.code` of the error body, e.g.
    "idempotency_key_reused"), or None when `error` is not an API status error
    or has no code. Branch on it rather than on the message. (BMA does not set
    `error.details.error_code`.)"""
    if not isinstance(error, APIStatusError):
        return None
    body = error.body
    inner = body.get("error") if isinstance(body, dict) else None
    if not isinstance(inner, dict):
        return None
    code = inner.get("code")
    return code if isinstance(code, str) and code else None
