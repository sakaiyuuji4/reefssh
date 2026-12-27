'use strict';

// Do not store commands or terminal text. OSC 133, when provided by the
// remote shell, marks command start (C), completion (D) and prompts (A/B).
function initActivity(s) {
  const a = (s.activity = { submitted: false, executing: false, generation: 0 });
  s.term.parser.registerOscHandler(133, (data) => {
    const mark = data.split(';', 1)[0];
    if (mark === 'C') {
      a.executing = true;
      a.generation++;
    } else if (mark === 'A' || mark === 'B' || mark === 'D') {
      a.executing = false;
      a.submitted = false;
    }
    return true;
  });
}

function activityInput(s, data) {
  if (!/[\r\n]/.test(data)) return;
  const a = s.activity;
  const buffer = s.term.buffer.active;
  a.submitted = true;
  a.generation++;
  a.row = buffer.baseY + buffer.cursorY;
}

function activityOutput(s) {
  const a = s.activity;
  if (!a.submitted || a.executing) return;
  const buffer = s.term.buffer.active;
  const row = buffer.baseY + buffer.cursorY;
  if (buffer.type === 'alternate' || !buffer.cursorX) return;
  // Ignore echoes on the input line. At the scrollback limit the row may
  // stop advancing. An uncertain prompt then goes through the SSH check.
  if (row === a.row) return;
  const line = buffer.getLine(row)?.translateToString(true, 0, buffer.cursorX);
  if (line && /(?:[$#❯➜]|(?:^|[^\d])%)$/u.test(line.trimEnd())) a.submitted = false;
}

function receiveForeground(s, m) {
  s.activity?.resolve?.(m.running);
}

function checkForeground(s) {
  const a = s.activity;
  const generation = a.generation;
  return new Promise((resolve) => {
    const timer = setTimeout(() => a.resolve(null), 1250);
    a.resolve = (running) => {
      clearTimeout(timer);
      delete a.resolve;
      // A newer command invalidates this response. An unavailable probe
      // falls back to the latest prompt state without writing into the PTY.
      if (running === false && generation === a.generation) a.submitted = false;
      resolve();
    };
    send(s, { op: 'checkForeground' });
  });
}

let checkingClose = false;
function requestDisconnect(target) {
  if (checkingClose) return;
  if (edit) {
    closeEditor();
    if (edit) return;
  }
  if (modal.open) {
    cancelDialog();
    return;
  }
  const live = () =>
    (target ? [target] : [...sessions.values()]).filter((s) => s.phase === 'ready');
  const transferring = (s) => s.transferTasks && [...s.transferTasks.values()].some(transferBusy);
  const running = (s) => s.term.buffer.active.type === 'alternate' || s.activity.executing;
  const finish = () => {
    checkingClose = false;
    if (edit || modal.open || (target && sessions.get(target.id) !== target)) return;
    const close = () => target ? removeSession(target.id) : window.ipc.postMessage('quit');
    const ready = live();
    const directions = new Set();
    for (const s of ready) {
      for (const task of s.transferTasks?.values() ?? []) {
        if (transferBusy(task)) directions.add(task.direction);
      }
    }
    const reasons = [];
    if (ready.some((s) => s.moving)) reasons.push('正在移动文件');
    if (ready.some((s) => running(s) || s.activity.submitted)) reasons.push('有前台程序正在运行');
    if (directions.size) {
      const verb = directions.size > 1 ? '上传和下载' : directions.has('upload') ? '上传' : '下载';
      reasons.push('正在' + verb + '文件');
    }
    if (!reasons.length) return close();
    const action = target ? '断开' : '退出';
    confirmBox(target ? '关闭会话' : '退出 ReefSSH', `${reasons.join('，同时')}，是否${action}？`, action, close);
  };
  const ready = live();
  if (ready.some((s) => transferring(s) || running(s) || s.moving)) return finish();
  const uncertain = ready.filter((s) => s.activity.submitted);
  if (!uncertain.length) return finish();
  checkingClose = true;
  // Probe ambiguous sessions in parallel so the deadline applies to the
  // whole window, even when multiple servers have stopped responding.
  Promise.all(uncertain.map(checkForeground)).then(finish);
}

function closeSession(s) {
  requestDisconnect(s);
}

function askQuit() {
  requestDisconnect(null);
}
