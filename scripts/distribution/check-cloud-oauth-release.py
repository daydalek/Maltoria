#!/usr/bin/env python3
"""Require publisher-owned desktop OAuth clients in official promotable builds.

Only print configuration names and reasons, never environment values.
"""
import argparse
import os
import re
import sys
import uuid

OFFICIAL = "daydalek/maltoria"
GOOGLE_IDS = ("MALTORIA_GOOGLE_DRIVE_CLIENT_ID", "MALTORIA_GOOGLE_ARCHIVE_CLIENT_ID")
GOOGLE_SECRETS = ("MALTORIA_GOOGLE_DRIVE_DESKTOP_SECRET", "MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET")
MS_IDS = ("MALTORIA_ONEDRIVE_CLIENT_ID", "MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID")


def canonical_uuid(value: str) -> bool:
    try:
        return uuid.UUID(value).int != 0 and str(uuid.UUID(value)) == value.lower()
    except ValueError:
        return False


def errors(env: dict[str, str]) -> list[str]:
    result = []
    for key in GOOGLE_IDS:
        if not re.fullmatch(r"[a-zA-Z0-9_-]+\.apps\.googleusercontent\.com", env.get(key, "")):
            result.append(f"{key}: configure a Google desktop OAuth client ID")
    for key in GOOGLE_SECRETS:
        if not re.fullmatch(r"[a-zA-Z0-9._-]{1,512}", env.get(key, "")):
            result.append(f"{key}: configure its matching desktop app parameter (not a web client secret)")
    for key in MS_IDS:
        if not canonical_uuid(env.get(key, "")):
            result.append(f"{key}: configure a Microsoft Personal public-client application ID")
    for backup, archive in (GOOGLE_IDS, MS_IDS):
        if env.get(backup) and env[backup].lower() == env.get(archive, "").lower():
            result.append(f"{backup} and {archive} must use distinct app registrations")
    return result


def required(repository: str, ref: str, event: str) -> bool:
    return repository.lower() == OFFICIAL and (
        ref.startswith("refs/tags/") or (ref == "refs/heads/main" and event == "workflow_dispatch")
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--required", action="store_true", help="validate unconditionally for local release testing")
    args = parser.parse_args()
    if not args.required and not required(
        os.getenv("GITHUB_REPOSITORY", ""), os.getenv("GITHUB_REF", ""), os.getenv("GITHUB_EVENT_NAME", "")
    ):
        print("Cloud OAuth: not an official release build; local ZIP and test builds do not require registration.")
        return 0
    issues = errors(dict(os.environ))
    if issues:
        for issue in issues:
            print(f"Cloud OAuth: {issue}", file=sys.stderr)
        print("No official package will be built until publisher registrations are configured.", file=sys.stderr)
        return 1
    print("Cloud OAuth: publisher configuration is present. Live provider acceptance remains separate.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
