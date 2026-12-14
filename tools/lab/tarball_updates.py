"""Exercise the bundled installer's commit boundary without a desktop or server."""

import json
import os
from pathlib import Path
import signal
import socket
import subprocess

from desktop_updates import BASE, INTERRUPTED, ROOT, UPDATE, install, installer_tools, publish, require, selected
from update_feed import CURL_FLAGS, LATEST, REPO, WRITE_OUT, Feed


# Stop the installer itself, not a subprocess whose failure would run the EXIT trap.
FAULT = '''#!/bin/sh
if [ "${0##*/}" = rm ] && [ "$FAULT" = prune ] && [ "$1" = -rf ]; then
    case $3 in
        "$XDG_DATA_HOME"/.rex-ox-installer-v1/release.*) ;;
        *) exec /usr/bin/rm "$@" ;;
    esac
elif [ "$1" = -xzf ] && [ "$FAULT" = extract ]; then
    /usr/bin/tar "$@" || exit 1
elif [ "$1" = -Tf ] && [ "$4" = "$XDG_DATA_HOME/.rex-ox-installer-v1/current" ]; then
    case $FAULT in
        before) ;;
        after) /usr/bin/mv "$@" || exit 1 ;;
        *) exec /usr/bin/mv "$@" ;;
    esac
else
    exec /usr/bin/${0##*/} "$@"
fi
kill -KILL "$PPID"
'''


def worker(env, entry, base, receipt=None, fault=''):
    mode = '--apply-tarball' if receipt else '--prepare-tarball'
    command = ['/bin/sh', '-c', 'exec 3<"$1" 4>&1 1>&2; shift; exec /bin/sh "$@"', 'fixture', entry,
               ROOT / 'scripts/install.sh', mode, '--version', 'v' + UPDATE, '--base', base]
    if receipt:
        command.extend(['--receipt', receipt])
    caller, child = socket.socketpair(type=socket.SOCK_SEQPACKET)
    with caller, child, subprocess.Popen(command, env=dict(env, FAULT=fault), stdin=subprocess.DEVNULL,
                                         stdout=child, stderr=subprocess.PIPE) as process:
        child.close()
        caller.settimeout(30)
        fields = caller.recv(256).decode().split()
        if receipt and fault != 'extract':
            require(fields[:2] == ['ready-v1', str(base)] and len(fields) == 3, 'missing ready packet')
            caller.sendall(f'commit-v1 {base} {fields[2]}\n'.encode())
        caller.close()
        _, errors = process.communicate(timeout=30)
        require(process.returncode == (-signal.SIGKILL if fault else 0), errors.decode())
    if not receipt:
        require(fields[:4] == ['prepared-v1', 'v' + UPDATE, os.uname().machine, str(base)], 'wrong receipt')
        return fields[4]
    return Path(fields[2]) if fields else None


def exercise_installer(lab):
    lab.make()
    arch = os.uname().machine
    entry = lab.dir / 'cache/incoming'
    entry.mkdir(mode=0o700)
    with Feed() as feed:
        tools = installer_tools(lab.dir / 'tools', feed)
        env = lab.env(PATH=tools)
        feed.expect(BASE, publish(lab.dir, BASE, arch))
        install(env, '--tarball', '--version', 'v' + BASE)
        base = selected(env, BASE)
        feed.expect(UPDATE, publish(lab.dir, UPDATE, arch))
        receipt = worker(env, entry, base)
        require(selected(env, BASE) == base, 'prepare changed current')
        feed.expect(INTERRUPTED, {}, latest=True)
        latest = subprocess.check_output(['curl', *CURL_FLAGS, '--max-filesize', '1048576', '--output', '/dev/null',
                                          '--write-out', WRITE_OUT, '--', REPO + LATEST], env=env, timeout=10)
        require(latest.decode() == f'302 {REPO}/releases/tag/v{INTERRUPTED}', 'latest did not advance')
        print(json.dumps(dict(latest=INTERRUPTED, prepared=UPDATE, requests=feed.requests)), flush=True)
    (tools / 'curl').unlink()
    for tool in ('tar', 'mv', 'rm'):
        path = tools / tool
        path.unlink()
        path.write_text(FAULT)
        path.chmod(0o755)
    data = Path(env['XDG_DATA_HOME'])
    store = data / '.rex-ox-installer-v1'
    worker(env, entry, base, receipt, 'extract')
    [stage] = data.glob('.rex-ox-stage.*')
    require((stage / '.transaction').is_file(), 'interrupted stage not recorded')
    require(selected(env, BASE) == base, 'extraction changed current')
    worker(env, entry, base, receipt, 'before')
    require(not stage.exists(), 'recorded stage not removed')
    require(selected(env, BASE) == base, 'pre-rename fault changed current')
    target = worker(env, entry, base, receipt, 'after')
    require(selected(env, UPDATE, base) == target, 'post-rename fault lost the switch')
    install(env, '--rollback')
    require(selected(env, BASE) == base and not (store / target).exists(), 'offline rollback failed')
    # Leave an unselected release so the next switch has something to prune.
    worker(env, entry, base, receipt, 'before')
    target = worker(env, entry, base, receipt, 'prune')
    require(selected(env, UPDATE, base) == target, 'prune interruption lost the pinned release')
    install(env, '--rollback')
    target = worker(env, entry, base, receipt)
    require(selected(env, UPDATE, base) == target, 'wrong pinned release')
    require(not list(store.glob('.switch.*')), 'abandoned switch not cleaned up')
    with Feed() as feed:
        curl = feed.install_curl(tools)
        feed.expect(INTERRUPTED, publish(lab.dir, INTERRUPTED, arch))
        install(env, '--tarball', '--update', '--version', 'v' + INTERRUPTED)
        newer = selected(env, INTERRUPTED, target)
    curl.unlink()
    install(env, '--rollback')
    require(selected(env, UPDATE) == target and not (store / newer).exists(), 'terminal rollback failed')
    install(env, '--uninstall')
    require(not store.exists() and not (lab.home / '.local/bin/rex-gui').is_symlink(), 'offline uninstall failed')
    print(json.dumps(dict(stage_cleanup=True, before=BASE, after=UPDATE, prune=UPDATE, rollback=BASE, offline_uninstall=True)))
