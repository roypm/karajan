#!/usr/bin/env python3
"""Deterministic app-server fixture; never calls a model or executes commands."""
import json
import os
from pathlib import Path
import re
import sys
import threading
import time
import uuid

if '--version' in sys.argv:
    print('codex-cli fixture-0.172.0')
    raise SystemExit

home = Path(os.environ['KRJ_FIXTURE_HOME'])
home.mkdir(parents=True, exist_ok=True)
file = home / 'threads.json'
threads = json.loads(file.read_text()) if file.exists() else {}
active = {}
calls = {}
write_lock = threading.Lock()
mode = os.environ.get('KRJ_FIXTURE_MODE', '')


def emit(value):
    with write_lock:
        print(json.dumps(value), flush=True)


def notification(method, params):
    emit({'method': method, 'params': params})


def save():
    tmp = file.with_suffix('.tmp')
    tmp.write_text(json.dumps(threads))
    tmp.replace(file)


def complete(tid, turn, text, status='completed'):
    if active.get(tid) != turn:
        return
    if text:
        item = {'id': 'item_' + turn, 'type': 'agentMessage', 'text': text, 'phase': 'final_answer'}
        notification('item/agentMessage/delta', {'threadId': tid, 'turnId': turn, 'itemId': item['id'], 'delta': text})
        notification('item/completed', {'threadId': tid, 'turnId': turn, 'item': item})
    notification('thread/tokenUsage/updated', {'threadId': tid, 'turnId': turn, 'tokenUsage': {'last': {'totalTokens': 600}, 'total': {'totalTokens': 9000}, 'modelContextWindow': 1000}})
    notification('turn/completed', {'threadId': tid, 'turn': {'id': turn, 'status': status, 'error': None, 'items': []}})
    active.pop(tid, None)


def delayed_complete(tid, turn, text):
    for _ in range(1000):
        if (home / 'release').exists():
            complete(tid, turn, text)
            return
        if active.get(tid) != turn:
            return
        time.sleep(.02)


for line in sys.stdin:
    message = json.loads(line)
    method = message.get('method')
    params = message.get('params', {})
    ident = message.get('id')
    if method is None:
        call = calls.pop(str(ident), None)
        if call:
            tid, turn, group = call
            if not any(v[2] == group for v in calls.values()):
                complete(tid, turn, 'Tasks queued')
        continue
    if ident is None:
        continue
    def reply(result):
        emit({'id': ident, 'result': result})
    if method == 'initialize':
        reply({'userAgent': 'fixture', 'platformFamily': 'unix', 'platformOs': 'linux', 'codexHome': str(home)})
    elif method == 'model/list':
        reply({'data': [{'model': 'fixture-model', 'id': 'fixture-model', 'displayName': 'Fixture', 'isDefault': True, 'defaultReasoningEffort': 'medium', 'supportedReasoningEfforts': [{'reasoningEffort': effort, 'description': effort.title()} for effort in ('low', 'medium', 'high', 'xhigh', 'max')]}], 'nextCursor': None})
    elif method == 'account/rateLimits/read':
        reply({'rateLimits': {'primary': {'usedPercent': 12, 'windowDurationMins': 300, 'resetsAt': 9999999999}}})
    elif method in ('thread/start', 'thread/resume'):
        tid = params.get('threadId') or 'thread_' + uuid.uuid4().hex
        thread = threads.setdefault(tid, {})
        thread.update(params)
        save()
        policy = params.get('sandbox', 'read-only')
        reply({'thread': {'id': tid}, 'model': params.get('model') or 'fixture-model', 'sandbox': {'type': policy}, 'approvalPolicy': params.get('approvalPolicy', 'never')})
    elif method == 'turn/start':
        tid = params['threadId']
        if 'effort' in params:
            threads.setdefault(tid, {})['lastEffort'] = params['effort']
            save()
        if tid in active:
            emit({'id': ident, 'error': {'code': -1, 'message': 'duplicate active turn'}})
            continue
        turn = 'turn_' + uuid.uuid4().hex
        active[tid] = turn
        reply({'turn': {'id': turn, 'status': 'inProgress'}})
        notification('turn/started', {'threadId': tid, 'turn': {'id': turn, 'status': 'inProgress'}})
        text = params['input'][0]['text']
        if 'outputSchema' in params:
            payload = json.loads(text.split('\n', 1)[1])
            allowed = payload['allowed_results']
            result = 'changes_requested' if 'changes_requested' in allowed and payload['attempt'] == 1 and mode != 'hold-reviewer' else 'done'
            handoff = {'result': result, 'summary': 'Diagnostic stage completed', 'findings': [], 'artifacts': [], 'checks': [{'description': 'fixture assertion', 'result': 'passed'}], 'blockers': []}
            if result == 'changes_requested':
                handoff['findings'] = [{'id': 'H1', 'reference': 'sample.txt', 'problem': 'Diagnostic review finding', 'requested_change': 'Address H1', 'criterion': 'H1 resolved'}]
            if mode == 'hold-reviewer' and 'changes_requested' in allowed:
                threading.Thread(target=delayed_complete, args=(tid, turn, json.dumps(handoff)), daemon=True).start()
            else:
                complete(tid, turn, json.dumps(handoff))
        elif text.startswith('create'):
            count = int((re.search(r'create (\d+)', text) or [None, '1'])[1])
            group = uuid.uuid4().hex
            requests = []
            for n in range(count):
                call_id = 'create_' + uuid.uuid4().hex
                brief = {'title': f'Task {n+1}', 'objective': 'Diagnostic task', 'criteria': ['Diagnostic passes'], 'restrictions': [], 'references': []}
                for duplicate in range(2 if 'duplicate' in text else 1):
                    req_id = call_id + '_' + str(duplicate)
                    calls[req_id] = (tid, turn, group)
                    requests.append({'id': req_id, 'method': 'item/tool/call', 'params': {'threadId': tid, 'turnId': turn, 'callId': call_id, 'tool': 'krj_create_task', 'arguments': brief}})
            for request in requests:
                emit(request)
        elif text == 'hold':
            pass
        elif text in ('approval', 'file-approval', 'human-approval'):
            req_id = uuid.uuid4().hex
            calls[req_id] = (tid, turn, req_id)
            if text == 'file-approval':
                notification('item/started', {'threadId': tid, 'turnId': turn, 'item': {'id': req_id, 'type': 'fileChange', 'changes': [{'path': 'sample.txt', 'diff': '+diagnostic-content'}]}})
                emit({'id': req_id, 'method': 'item/fileChange/requestApproval', 'params': {'threadId': tid, 'turnId': turn, 'itemId': req_id, 'reason': 'diagnostic', 'grantRoot': str(home)}})
            else:
                emit({'id': req_id, 'method': 'item/commandExecution/requestApproval', 'params': {'threadId': tid, 'turnId': turn, 'itemId': req_id, 'kind': 'humanCommand' if text == 'human-approval' else 'command', 'command': 'fixture-only', 'reason': 'diagnostic'}})
        else:
            complete(tid, turn, 'Diagnostic response')
    elif method == 'turn/interrupt':
        reply({})
        complete(params['threadId'], params['turnId'], '', 'interrupted')
    else:
        reply({})
