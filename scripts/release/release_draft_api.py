"""Create a new GitHub draft and audit its attachments by ID. Never retry writes."""

from contextlib import ExitStack, contextmanager
from http.client import HTTPException, HTTPSConnection
import json
import re
from urllib.parse import urlencode, urlsplit

from release_inputs import ENDPOINT, REPO, api_get, unique_object

API = "api.github.com"
UPLOADS = "uploads.github.com"
ASSET_HOSTS = {"release-assets.githubusercontent.com", "objects.githubusercontent.com"}
RELEASES = f"{ENDPOINT}/releases"
MAX_RESPONSE = 2 * 1024 * 1024


def release_id(record):
    identifier = record.get("id") if isinstance(record, dict) else None
    if type(identifier) is not int or not 0 < identifier < 10**20:
        raise ValueError("GitHub did not return a valid release or attachment ID.")
    return identifier


class GitHubReleaseAPI:
    def __init__(self, env):
        self.env = env
        self.token = env["GH_TOKEN"]
        if not self.token:
            raise ValueError("Use the workflow token to create and audit a draft.")

    def list(self, resource):
        pages = api_get(self.env, f"releases{resource}?per_page=100", paginate=True)
        if not isinstance(pages, list) or not pages or any(not isinstance(page, list) for page in pages):
            raise ValueError("GitHub did not return a complete release or attachment list.")
        records = [item for page in pages for item in page]
        if len({release_id(item) for item in records}) != len(records):
            raise ValueError("GitHub returned duplicate IDs. The list may have changed during pagination.")
        return records

    @contextmanager
    def request(self, method, host, path, *, accept="application/vnd.github+json", body=None, headers=None):
        request_headers = {"Accept": accept, "User-Agent": "rex-ox-release-workflow"}
        if host in (API, UPLOADS):
            request_headers |= {"Authorization": f"Bearer {self.token}", "X-GitHub-Api-Version": "2022-11-28"}
        connection = HTTPSConnection(host, timeout=120)
        try:
            # A fresh connection and no redirects or retries on POST. Do not log bodies or signed URLs.
            connection.request(method, path, body=body, headers=request_headers | (headers or {}))
            with connection.getresponse() as response:
                yield response
        except (OSError, HTTPException):
            raise ValueError("GitHub did not return a usable response to the release request.") from None
        finally:
            connection.close()

    @staticmethod
    def read_json(response, status):
        if response.status != status:
            raise ValueError(f"GitHub returned HTTP {response.status} for the release request.")
        body = response.read(MAX_RESPONSE + 1)
        if len(body) > MAX_RESPONSE:
            raise ValueError("GitHub returned an oversized release response.")
        try:
            return json.loads(body, object_pairs_hook=unique_object)
        except (ValueError, RecursionError):
            raise ValueError("GitHub returned an invalid release response.") from None

    def create(self, plan):
        # Read-back cannot see make_latest, so it checks prerelease. A stable draft keeps GitHub's default.
        latest = {"make_latest": "false"} if plan.prerelease else {}
        body = json.dumps({"tag_name": plan.tag, "target_commitish": plan.commit, "name": plan.title,
                           "body": plan.notes, "draft": True, "prerelease": plan.prerelease} | latest).encode("utf-8")
        with self.request("POST", API, f"/{RELEASES}", body=body, headers={"Content-Type": "application/json"}) as response:
            return self.read_json(response, 201)

    def upload(self, identifier, asset, stream):
        query = urlencode({"name": asset.name})
        headers = {"Content-Type": "application/octet-stream", "Content-Length": str(asset.size)}
        with self.request("POST", UPLOADS, f"/{RELEASES}/{identifier}/assets?{query}", body=stream, headers=headers) as response:
            return self.read_json(response, 201)

    def get(self, identifier):
        return api_get(self.env, f"releases/{identifier}")

    def download_digest(self, identifier, size, hash_stream):
        with self.request("GET", API, f"/{RELEASES}/assets/{identifier}", accept="application/octet-stream") as response:
            if response.status == 200:
                return hash_stream(response, size)
            if response.status not in (301, 302, 303, 307, 308):
                raise ValueError("GitHub did not return the uploaded attachment bytes.")
            location = urlsplit(response.getheader("Location", ""))
        if (location.scheme != "https" or location.netloc not in ASSET_HOSTS or not location.path.startswith("/")
                or location.fragment):
            raise ValueError("GitHub returned an unexpected attachment download location.")
        with self.request("GET", location.netloc, f"{location.path}?{location.query}") as response:
            if response.status != 200:
                raise ValueError("Could not read the uploaded attachment bytes.")
            return hash_stream(response, size)


def require_absent(api, tag):
    # List all releases with the write token, which can see existing drafts.
    # A lookup by tag or an anonymous list cannot establish absence.
    releases = api.list("")
    if any(not isinstance(release.get("tag_name"), str) or not release["tag_name"] for release in releases):
        raise ValueError("GitHub returned release records without valid tags. No draft was created.")
    if any(release["tag_name"] in (tag, f"refs/tags/{tag}") for release in releases):
        raise ValueError("A release or draft already exists for this tag. No files or notes were changed.")
    return {release_id(release) for release in releases}


def require_draft(release, identifier, plan):
    if not (release_id(release) == identifier and release.get("draft") is True and release.get("prerelease") is plan.prerelease
            and release.get("tag_name") == plan.tag and release.get("name") == plan.title and release.get("body") == plan.notes):
        raise ValueError("The release ID, draft or prerelease state, tag, title, or notes differ from the reviewed draft.")


def require_attachment(record, asset):
    if not (isinstance(record, dict) and record.get("name") == asset.name and record.get("state") == "uploaded"
            and type(record.get("size")) is int and record["size"] == asset.size):
        raise ValueError(f"GitHub did not report a complete upload for {asset.name}.")
    observed = record.get("digest")
    if observed is not None and observed != f"sha256:{asset.digest}":
        raise ValueError(f"GitHub reported a different SHA-256 for {asset.name}.")


def write_and_audit(api, plan, *, last_check, open_asset, hash_stream, record_id, confirm_source, report_success):
    if plan.tag.startswith("v1.0.0"):
        raise ValueError("v1.0.0 is source only. Do not create a binary draft for this tag.")
    creating, identifier = False, None
    try:
        with ExitStack() as stack:
            # Check all staged bytes before the first write. Upload those same open files.
            streams = [stack.enter_context(open_asset(asset)) for asset in plan.assets]
            last_check()
            known_releases = require_absent(api, plan.tag)
            creating = True
            created = api.create(plan)
            identifier = release_id(created)
            record_id(identifier)
            if identifier in known_releases:
                raise ValueError("The create response identified a release that already existed.")
            require_draft(created, identifier, plan)
            if created.get("assets") != []:
                raise ValueError("The newly created draft is not empty.")
            url = upload_and_audit(api, plan, identifier, streams, hash_stream)
            # Release records name the tag, not the commit the live ref resolves to.
            confirm_source()
    except Exception as error:
        # After POST, keep recovery guidance even for an unexpected local error.
        detail = f" {error}" if isinstance(error, ValueError) else ""
        if identifier is not None:
            raise ValueError(f"Draft {identifier} did not pass read-back. Do not retry or publish it.{detail}") from None
        if creating:
            raise ValueError("Draft creation did not return a confirmed ID. Inspect all releases before doing anything else. "
                             f"Do not retry or publish a draft from this attempt.{detail}") from None
        raise
    try:
        report_success(url)
    except Exception:
        raise ValueError(f"Draft {identifier} passed read-back, but the job could not write the summary. Do not retry or publish it.") from None


def upload_and_audit(api, plan, identifier, streams, hash_stream):
    ids = {}
    for asset, stream in zip(plan.assets, streams, strict=True):
        uploaded = api.upload(identifier, asset, stream)
        ids[asset.name] = release_id(uploaded)
        require_attachment(uploaded, asset)
    records = api.list(f"/{identifier}/assets")
    if any(not isinstance(item.get("name"), str) for item in records):
        raise ValueError("GitHub returned attachment records without valid names.")
    attachments = {item["name"]: item for item in records}
    if (len(records) != len(ids) or attachments.keys() != ids.keys() or len(set(ids.values())) != len(ids)):
        raise ValueError("The draft does not have the exact approved attachment set.")
    for asset in plan.assets:
        attachment = attachments[asset.name]
        if release_id(attachment) != ids[asset.name]:
            raise ValueError(f"The attachment ID changed for {asset.name}.")
        require_attachment(attachment, asset)
    for asset in plan.assets:
        if api.download_digest(ids[asset.name], asset.size, hash_stream) != asset.digest:
            raise ValueError(f"The downloaded SHA-256 differs for {asset.name}.")
    release = api.get(identifier)
    require_draft(release, identifier, plan)
    url = release.get("html_url")
    prefix = f"https://github.com/{REPO}/releases/tag/"
    if not isinstance(url, str) or not url.startswith(prefix) or not re.fullmatch(
            rf"(?:{re.escape(plan.tag)}|untagged-[0-9a-f]{{1,64}})", url[len(prefix):]):
        raise ValueError("GitHub did not return a draft URL for this repository.")
    return url
