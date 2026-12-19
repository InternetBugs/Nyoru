// Load the Web client's actual terminal engine. No DOM, network or SSH.
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { Terminal } = require('../../../apps/web/node_modules/@xterm/xterm');
const [normal, enter, late, update, exit] = JSON.parse(readFileSync(0, 'utf8'));

async function run() {
  const terminal = new Terminal({ scrollback: 10000, allowProposedApi: true });
  const replies = [];
  terminal.onData(data => replies.push(data));
  for (const id of [8, 52]) {
    terminal.parser.registerOscHandler(id, () => assert.fail('unexpected OSC ' + id));
  }
  async function apply(view, x, y, paste) {
    terminal.resize(view.cols, view.rows);
    if (view.reset) terminal.reset();
    await new Promise(resolve => terminal.write(view.ansi, resolve));
    const buffer = terminal.buffer.active;
    assert.equal(buffer.type, view.alt ? 'alternate' : 'normal');
    assert.equal(buffer.cursorX, x);
    assert.equal(buffer.cursorY, y);
    assert.equal(terminal.modes.bracketedPasteMode, paste);
    const rows = Array.from({ length: view.rows }, (_, i) =>
      buffer.getLine(buffer.baseY + i).translateToString(true));
    assert.equal(rows.join('\n').trimEnd(), view.screen.trimEnd());
    if (!view.alt) {
      assert.equal(buffer.baseY, 10000);
      assert.equal(buffer.getLine(9999).translateToString(true), 'history');
    }
  }
  await apply(normal, 2, 2, false);
  await apply(enter, 3, 1, true);
  await apply(late, 3, 1, true);
  await apply(update, 5, 1, true);
  await apply(exit, 4, 2, false);
  assert.deepEqual(replies, []);
  terminal.dispose();
}
run().catch(error => { console.error(error); process.exitCode = 1; });
