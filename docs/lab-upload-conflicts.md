# Uploads that keep existing files

**Upload to Pane Folder…** replaces files that have the same name and
merges folders. The question was whether the client can instead offer an
upload that leaves existing files alone, with a guarantee. It can't. The
Rex filesystem methods have no create-only write, no rename that refuses
to replace, and no other atomic primitive a client can reach. Keep the
current confirmation, and keep telling the user what an upload replaces.

Rex has to add the support. [Server support that is
missing](#server-support-that-is-missing) lists what.

## What ran

The probe called `com.superlogical.fs.upload_begin` directly, with
archives it built itself, on a private lab server for each build. It read
and wrote the server's filesystem from the same machine to see what an
upload changed. It paired each upload with a second writer when the case
needed one.

| Server build | Negotiated revision |
| --- | ---: |
| Rex 1.0.1 | r31 |
| Rex 1.0.2-snapshot.3133 | r41 |
| Rex 1.0.2-snapshot.3317 | r41 (the client's cap; the server offers up to r47) |

The three builds gave the same result in every case that does not depend
on timing. The timing cases are in their own rows. The probe is in
[lab-upload-conflicts.patch](lab-upload-conflicts.patch). It adds one
ignored test file and changes nothing else.

## What the server offers

- **The schema.** `rex api describe com.superlogical.fs.upload_begin`
  printed the same text on all three builds. The arguments are `ref`,
  `roots`, `entries`, `size` and `path`. None of them chooses what happens
  when a name exists. `path` says that a single root "replaces a file
  already there".
- **Unknown arguments are ignored.** The schema says
  `additionalProperties: false`, but `upload_begin` accepted twelve
  guessed settings (`overwrite=false`, `exclusive=true`,
  `no_clobber=true`, `on_conflict="skip"` and eight others). In each
  case the existing file was replaced anyway. A client can't find out
  whether a build supports a conflict option by sending one.
- **No other write primitive.** `rex cp` takes `-r`, `--progress` and
  `-s`. Its help says that a file replaces a file and a folder is merged
  into. The filesystem block has only `download_begin` and
  `upload_begin`. `com.superlogical.terminal.list_dir` lists a folder
  and cannot write.

## What an upload does to names that exist

Each row is one probe case. Paths are synthetic.

| Case | Result on all three builds |
| --- | --- |
| `a.txt` and a folder `d` uploaded into a folder that has both | `a.txt` and `d/a.txt` replaced, `d/b.txt` added, `d/keep.txt` kept. Close 1000. |
| One file sent to a path that is an existing file | Replaced. Close 1000. |
| A file where a folder exists, a folder where a file exists, or a folder two levels down where a file exists | Close 4006 (`data stream broke a rule`). Nothing changed, including new files that came earlier in the archive. |
| A file named like a symbolic link, or like a broken one | The link is replaced. The file it pointed to is untouched. Close 1000. |
| Two roots named `x`, or one file twice inside a folder, or a file and a folder both named `x` | Close 4006. Nothing written. |
| Two roots named `a.txt` and `A.txt` | Both written. Close 1000. The lab filesystem is case-sensitive. |
| One folder named twice in the archive | The two copies merge. Close 1000. |
| A competitor creates `late.txt` after `upload_begin` returns, before any byte | The competitor's file is replaced. Close 1000. |
| The same, after the last byte and before the end message | The competitor's file is replaced. Close 1000. |
| A competitor creates a folder where the upload has a file | Close 4006. The competitor's folder is intact. |
| A competitor creates `d/` with `a.txt` and `keep.txt`, and the upload has `d/a.txt` and `d/b.txt` | `d/a.txt` replaced, `d/b.txt` added, `d/keep.txt` kept. Close 1000. |
| A competitor races the end message, 40 rounds a run, each trying to create the file with `O_EXCL` 0 to 5.85 ms after the message | In the last run on each build, 37, 36 and 37 rounds had the upload win and the competitor's create fail. In the other 3, 4 and 3 the competitor's file was created first and then silently replaced. Earlier runs on the same builds replaced between 3 and 10 of 40. |

The server refuses a type mismatch and an ambiguous archive, and it
refuses before it changes anything. It never refuses because a file of
the same type is already there, so a file created late is replaced just
as an early one is.

### Staging and publishing

During an upload the server keeps a hidden folder named
`.rex-fs-<26 characters>` in the destination folder, from the first bytes
until the upload is published. A listing of that folder sees it. Polling
every 0.2 ms during a 300-file upload:

- A new folder appeared in one step with all 300 files. Four distinct
  states were seen on each build, none of them partial.
- A merge into an existing folder published file by file. The polling
  logged 19 to 29 distinct states while the folder filled, depending on
  the build.

So the server publishes a new folder in one step and a merge one file at
a time.

### An upload whose final write is not confirmed

Dropping the stream before the end message left the destination as it was
and left no staging folder, in every run.

Dropping it right after the end message gave different results for the
same input. A single file replacing `a.txt` left `old` in 2 of 7 runs
across the three builds and `new` in the other 5. For a merge of 300
files into a folder holding one, with the drop 0, 4, 7, 8, 9, 10, 11, 12,
14, 18 and 30 ms after the end message, the folder ended with either 1
entry (nothing published) or all 301. Never in between, and not in order
of delay. For example, on Rex 1.0.1 the 8 ms drop published and the 9 ms
drop did not; on snapshot.3317 the 9 ms drop published and the 10 ms drop
did not. No run left a staging folder.

The client can't tell which of the two happened, and the existing rule
holds: an upload with no close status after the end message is unknown,
and nothing retries it.

### The listing a client could check first

`terminal.list_dir` with `files: true` lists files and folders, and a
`prefix` filter ignores case. It left out a broken
symbolic link, which an upload replaces. A truncated reply has to be
refused, as `rex-tui` does.

## Two designs

### Skip conflicting items

The client lists the destination, removes every item whose name is
listed from the archive, and uploads the rest.

- **What it protects.** An item in the listing is not in the archive, so
  the server never touches it. For a folder the listing shows, skipping
  the whole folder is the only safe choice; merging into it needs one
  listing per folder level and each one has the gaps below.
- **What it does not.** A file created after the listing is replaced
  when its name is in the archive. The gap runs from the listing to the
  server's publication, and for a large upload that is the whole
  transfer time. A broken link the listing hides is replaced too.
- **Completed, skipped, uncertain.** The skipped items are known before
  the upload starts and stay known afterwards. The sent items are
  completed on close 1000. After a cancel before the end message they
  are known not to have been written. After a disconnect or a missing
  status once the end message is out they are uncertain together, and
  the results above show that "together" holds in this lab: all of one
  upload's items or none of them.

### Choose a fresh destination

The client picks a name that the listing doesn't show, wraps the upload
in a folder of that name (one root), and sends it to the pane's folder.
A single file can go to a new file name with `path`. The server refuses
two roots sent to a name that does not exist (`bad_request`, "is not a
directory"), so the wrapper folder is the only way to send several items.

- **What it protects.** A new wrapper folder is published in one step.
  Nothing that exists changes unless something takes the same name during
  the upload.
- **What it does not.** A folder or file created with the chosen name
  after the listing is merged into or replaced. The probe showed both: a
  competitor's file at the chosen name was replaced, and a competitor's
  folder at the wrapper's name was merged into with its same-named file
  replaced. A random suffix makes this unlikely and the folder name
  strange. A numbered name, like the one a download gets, collides with
  a second window or a script that picked the same number.
- **What the user loses.** The files land in a subfolder, not in the
  pane's folder under their own names. Terminal path insertion does not
  apply to this method and is unchanged.
- **Completed, skipped, uncertain.** Nothing is skipped. The upload is
  completed on close 1000, and uncertain after the end message without a
  status, as above. Dropping a new wrapper folder's stream was not
  probed; only the merge case was.

Neither design gives the guarantee. A download can promise it because the
client owns the local filesystem and picks the name there. An upload
changes a filesystem that the server owns, so only the server can refuse
to replace.

## Decision

Make no client change. The confirmation already says that files with the
same names are replaced and folders merged, and the probe supports that
sentence. `rex-tui` already refuses an upload whose name appears in the
listing and says that Rex can replace broken links the listing omits and
entries created after the check. This study supports that sentence too.

An option to skip or to use a fresh folder would tell the user that
their files are safe with a gap behind it, and the gap is widest in a
folder that other processes write to.

## Server support that is missing

Rex would have to provide all of these before the client offers the
option with a guarantee:

1. An `upload_begin` argument that makes publication refuse or skip a
   name that exists at the moment of publication, enforced with an
   atomic call (create-exclusive for files, rename-no-replace for
   folders). Replacing the check with a listing does not satisfy this.
2. A way to find out that a build supports it: either rejecting unknown
   arguments as the schema says, or naming the option in a capability the
   client can read before it sends anything.
3. A result that names which roots were written and which were skipped.
   Today the close status is 1000 or 4006, so a skip would have to be
   inferred.
4. A statement of what skip means inside a folder that is merged: per
   file, or the whole folder.

## Limits

- The server and the probe ran on one Linux machine over a Unix socket on
  a btrfs filesystem. Windows servers, other filesystems and network
  paths were not tested.
- Each case ran once per run of the probe. The probe ran two or three
  times on each build, and the timing cases (the race, the dropped
  streams) varied between runs.
- The competing writer is a local thread that writes the destination
  directly. It stands in for another process, and its timing in the race
  cases depends on the machine.
- A dropped stream was a client-side drop on a local socket, not a lost
  network. The client's own cancel and disconnect paths were not run
  against the lab.
- The probe sent its own archives to the filesystem method. Neither
  `rex-gui` nor `rex-tui` was driven, and the terminal-channel upload
  that **Insert File…** uses was not examined.
- The client cap is r41. Builds that offer r42 to r47 were not
  qualified, and only snapshot.3317 was run at that cap.

## Repeat the probe

Apply the patch to a disposable checkout, build the test, and run it
against a lab server with a session labelled `api-compat-fixture`. Use
your own scratch directory, which must be empty and absolute, and each
build's own executable.

```sh
git apply /path/to/lab-upload-conflicts.patch
scripts/build-cache.sh run --kache -- cargo test --locked -p rex-core \
    --test upload_conflict_probe --no-run
tools/lab/lab.py LAB server start --rex /path/to/rex
tools/lab/lab.py LAB session api-compat-fixture
REX_API_TEST_SOCKET="$(tools/lab/lab.py LAB path)/rex-run/server.sock" \
    REX_API_TEST_REVISION=31 REX_API_TEST_FS_DIR=/path/to/empty/scratch \
    /path/to/upload_conflict_probe-HASH --ignored --nocapture
tools/lab/lab.py LAB down
```

Use revision 41 with the two 1.0.2 snapshots. The probe prints one
line per case and a timeline for the staging check.
