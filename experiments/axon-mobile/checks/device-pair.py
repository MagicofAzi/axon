#!/usr/bin/env python3
"""Bounded virtual-device smoke. Only use fresh, explicitly assigned targets.

Preconditions: debug app installed on each target, journals independently provisioned,
Android->Mac reverse established. Sends two synthetic messages plus a withheld-receipt fixture into fresh journals.
Debug arguments drive app actions, not touch gestures. Evidence paths must be new.
"""
import argparse
import os
from pathlib import Path
import re
import shlex
import subprocess
import time


def run(*args, binary=False):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, timeout=15, text=not binary).stdout


def eventually(description, read, expected, timeout=30):
    end = time.monotonic() + timeout
    actual = ''
    while time.monotonic() < end:
        actual = read()
        if actual == expected:
            print(f'PASS {description}: {actual}', flush=True)
            return
        time.sleep(0.4)
    raise RuntimeError(f'{description}: expected {expected!r}, last observed {actual!r}')


def marker(text, prefix):
    rows = [line.partition(prefix)[2].rstrip('|') for line in text.splitlines() if prefix in line]
    return rows[-1] if rows else ''


def smoke():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('ios')
    p.add_argument('android')
    p.add_argument('evidence', type=Path)
    p.add_argument('--lost-receipt-only', action='store_true', help='requires the exact two-message baseline')
    opt = p.parse_args()
    if not re.fullmatch(r'[0-9a-fA-F-]{36}', opt.ios) or not re.fullmatch(r'emulator-[0-9]+', opt.android):
        p.error('an explicit simulator UDID and emulator serial are required')
    opt.evidence.mkdir()  # refuse any pre-existing evidence directory
    sim = ('xcrun', 'simctl')
    sdk = Path(os.environ.get('ANDROID_HOME', str(Path.home() / 'Library/Android/sdk')))
    adb = (str(sdk / 'platform-tools/adb'), '-s', opt.android)
    bundle = package = 'dev.axon.lab'
    assert run(*adb, 'get-state').strip() == 'device'
    assert run(*adb, 'shell', 'getprop', 'ro.kernel.qemu').strip() == '1'
    component = package + '/.MainActivity'
    assert 'tcp:49163 tcp:49163' in run(*adb, 'reverse', '--list')
    ios_log = None
    android_pid = None

    def iphone(name, *flags):
        nonlocal ios_log
        ios_log = opt.evidence / f'{name}.stdout'
        run(*sim, 'launch', '--terminate-running-process', f'--stdout={ios_log}',
            f'--stderr={ios_log.with_suffix(".stderr")}', opt.ios, bundle,
            '--axon-device-check', *flags)

    def droid(*flags):
        nonlocal android_pid
        cmd = ('am', 'start', '-W', '-S', '-n', component, '--ez', 'axon-device-check', 'true', *flags)
        out = run(*adb, 'shell', shlex.join(cmd))
        if 'Status: ok' not in out:
            raise RuntimeError(out)
        android_pid = run(*adb, 'shell', 'pidof', package).strip()
        if not android_pid.isdecimal():
            raise RuntimeError('app process not found')

    def ios_read():
        return marker(ios_log.read_text() if ios_log.exists() else '', 'AXON_DEVICE ')

    def android_logs():
        return run(*adb, 'logcat', '-d', '--pid=' + android_pid, '-s', 'AxonDevice:I', '*:S')

    def android_read():
        return 'online=' + marker(android_logs(), 'AxonDevice: online=')

    def photo(name, iphone):
        time.sleep(.35)  # allow layout to settle after the state marker
        path = opt.evidence / (name + '.png')
        if iphone:
            run(*sim, 'io', opt.ios, 'screenshot', str(path))
        else:
            png = run(*adb, 'exec-out', 'screencap', '-p', binary=True)
            if not png.startswith(b'\x89PNG\r\n\x1a\n'):
                raise RuntimeError('Android capture did not return a PNG')
            path.write_bytes(png)

    def android_evidence(name):
        (opt.evidence / f'{name}.log').write_text(android_logs())

    def check(desc, reader, online, rows=''):
        eventually(desc, reader, f'online={str(online).lower()} rows={rows}')

    a = 'Hello from Android'
    left = f'0:2:Hello from iPhone|1:2:{a}'
    right = f'1:2:Hello from iPhone|0:2:{a}'
    if not opt.lost_receipt_only:
        # Refuse to send the fixtures until both native journals are confirmed empty.
        iphone('ios-discover')
        droid()
        check('iOS Discover connected, empty journal', ios_read, True)
        check('Android Discover connected, empty journal', android_read, True)
        photo('ios-discover-online', True)
        photo('android-discover-online', False)
        android_evidence('android-discover')

        iphone('ios-send', '--axon-device-send=Hello from iPhone')
        check('iOS accepted application receipt', ios_read, True, '0:2:Hello from iPhone')
        check('Android independently admitted iOS text', android_read, True, '1:2:Hello from iPhone')
        droid('--es', 'axon-device-send', a)
        check('Android receipt and mixed journal order', android_read, True, right)
        check('iOS admitted Android text in mixed order', ios_read, True, left)
        iphone('ios-chat', '--axon-device-chat')
        check('iOS reopened conversation', ios_read, True, left)
        check('Android reconnected to restarted iOS app', android_read, True, right)
        photo('ios-chat', True)
        photo('android-chat', False)
        android_evidence('android-chat')

        iphone('ios-messages', '--axon-device-messages')
        check('iOS Messages rows after restart', ios_read, True, left)
        photo('ios-messages', True)
        droid('--ez', 'axon-device-messages', 'true')
        check('Android Messages rows after restart', android_read, True, right)
        photo('android-messages', False)
        android_evidence('android-messages')

        iphone('ios-recovery')
        check('iOS Discover before loss', ios_read, True, left)
        run(*adb, 'shell', 'am', 'force-stop', package)
        check('iOS detects peer loss with history intact', ios_read, False, left)
        photo('ios-discover-offline', True)
        droid()
        check('iOS automatically reconnects after Android restart', ios_read, True, left)
        check('Android restart preserved rows without a duplicate', android_read, True, right)

        run(*sim, 'terminate', opt.ios, bundle)
        check('Android detects peer loss with history intact', android_read, False, right)
        photo('android-discover-offline', False)
        iphone('ios-final')
        check('Android automatically reconnects after iOS restart', android_read, True, right)
        check('iOS restart preserved rows without a duplicate', ios_read, True, left)
        android_evidence('android-recovery')

    # The receiver drops exactly one app receipt, after committing the incoming row.
    droid('--ez', 'axon-device-chat', 'true', '--ei', 'axon-device-withhold', '2')
    iphone('ios-before-withhold')
    check('iOS retains baseline before fault injection', ios_read, True, left)
    check('Android retains baseline before fault injection', android_read, True, right)
    eventually('Android armed post-save receipt loss for ID 2',
               lambda: marker(android_logs(), 'AxonDevice: withhold '), 'id=2 code=0')
    text = 'One receipt deliberately lost'
    iphone('ios-withheld', f'--axon-device-send={text}')
    check('Android saved message despite missing receipt', android_read, True, f'{right}|1:2:{text}')
    check('iOS has not confirmed the saved message', ios_read, True, f'{left}|0:1:{text}')
    ids = '1:1|0:1|1:2'
    eventually('Android inbox contains ID 2 once', lambda: marker(android_logs(), 'AxonDevice: row_ids='), ids)
    photo('ios-not-confirmed', True)
    photo('android-admitted-no-receipt', False)
    iphone('ios-retry', '--axon-device-retry')
    check('iOS restart and same-ID retry obtain app receipt', ios_read, True, f'{left}|0:2:{text}')
    check('Android did not add a duplicate on retry', android_read, True, f'{right}|1:2:{text}')
    eventually('Android row IDs unchanged after retry', lambda: marker(android_logs(), 'AxonDevice: row_ids='), ids)
    photo('ios-confirmed-after-retry', True)
    photo('android-dedup-after-retry', False)
    android_evidence('android-withhold-retry')
    droid()
    iphone('ios-demo-ready')
    check('iOS persisted confirmed mixed timeline', ios_read, True, f'{left}|0:2:{text}')
    check('Android persisted deduplicated mixed timeline', android_read, True, f'{right}|1:2:{text}')
    photo('ios-demo-ready', True)
    photo('android-demo-ready', False)
    android_evidence('android-demo-ready')


if __name__ == '__main__':
    smoke()
