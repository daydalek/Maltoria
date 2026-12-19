#!/usr/bin/env python3
"""Require publisher-owned OneDrive registrations in promotable official builds.

Google Drive clients are provided by each user at runtime, never by release CI.

Only print configuration names and reasons, never environment values.
"""
import argparse
import os
import sys
import uuid

OFFICIAL = "daydalek/maltoria"
MS_IDS = ("MALTORIA_ONEDRIVE_CLIENT_ID", "MALTORIA_ONEDRIVE_ARCHIVE_CLIENT_ID")


def canonical_uuid(value: str) -> bool:
    try:
        return uuid.UUID(value).int != 0 and str(uuid.UUID(value)) == value.lower()
    except ValueError:
        return False


def errors(env: dict[str, str]) -> list[str]:
    result = []
    for key in MS_IDS:
        if not canonical_uuid(env.get(key, "")):
            result.append(f"{key}: configure a Microsoft Personal public-client application ID")
    backup, archive = MS_IDS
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
        print("No official package will be built until OneDrive publisher registrations are configured.", file=sys.stderr)
        return 1
    print("Cloud OAuth: OneDrive publisher configuration is present; Google uses personal clients at runtime. Live provider acceptance remains separate.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
