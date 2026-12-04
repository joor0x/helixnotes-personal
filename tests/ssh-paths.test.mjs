import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { transformWithEsbuild } from 'vite';

const source = await readFile(new URL('../src/lib/utils/ssh.ts', import.meta.url), 'utf8');
const { code } = await transformWithEsbuild(source, 'ssh.ts', { loader: 'ts', format: 'esm' });
const ssh = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);

test('SSH vault paths are recognised with either separator', () => {
	assert.equal(ssh.isSshPath('/__helix_ssh__/joor@ws:22/home/joor/notes'), true);
	assert.equal(ssh.isSshPath('\\__helix_ssh__\\joor@ws:22\\home\\joor\\notes\\a.md'), true);
	assert.equal(ssh.isSshPath('/home/joor/__helix_ssh__/notes'), false);
	assert.equal(ssh.isSshPath('C:\\Users\\joor\\notes'), false);
	assert.equal(ssh.isSshPath(null), false);
});

test('a vault path yields its connection and server folder', () => {
	assert.deepEqual(ssh.parseSshPath('/__helix_ssh__/joor@ws:2222/home/joor/notes'), { user: 'joor', host: 'ws', port: 2222, path: '/home/joor/notes' });
	assert.deepEqual(ssh.parseSshPath('/__helix_ssh__/joor@ws:22\\home\\joor\\My notes'), { user: 'joor', host: 'ws', port: 22, path: '/home/joor/My notes' });
	assert.deepEqual(ssh.parseSshPath('/__helix_ssh__/joor@[fe80::1]:22'), { user: 'joor', host: '[fe80::1]', port: 22, path: '/' });
	assert.equal(ssh.parseSshPath('/__helix_ssh__/broken/home'), null);
	assert.equal(ssh.sshAuthority('/__helix_ssh__/joor@ws:22/srv/a.md'), 'joor@ws:22');
});

test('URIs are built from fields and round-trip from paths', () => {
	assert.equal(ssh.buildSshUri({ user: 'joor', host: 'ws', port: 2222, path: '/home/joor/My notes' }), 'ssh://joor@ws:2222/home/joor/My%20notes');
	assert.equal(ssh.buildSshUri({ host: 'ws', path: 'C:\\ignored'.replace('C:', '') }), 'ssh://ws/ignored');
	assert.equal(ssh.buildSshUri({ host: 'ws', path: '~/notes' }), 'ssh://ws/~/notes');
	assert.equal(ssh.buildSshUri({ host: 'ws', path: 'notes' }), 'ssh://ws/~/notes');
	assert.equal(ssh.buildSshUri({ host: 'fe80::1', path: '/srv' }), 'ssh://[fe80::1]/srv');
	assert.equal(ssh.sshPathToUri('/__helix_ssh__/joor@ws:22/home/joor/notes'), 'ssh://joor@ws/home/joor/notes');
	assert.equal(ssh.sshPathToUri('/home/joor/notes'), null);
});

test('display paths are short and leave local paths alone', () => {
	assert.equal(ssh.sshDisplayPath('/__helix_ssh__/joor@ws:22/home/joor/notes'), 'joor@ws:/home/joor/notes');
	assert.equal(ssh.sshDisplayPath('/__helix_ssh__/joor@ws:2222/srv'), 'joor@ws:2222:/srv');
	assert.equal(ssh.sshDisplayPath('/home/joor/notes'), '/home/joor/notes');
});
