// Native end-to-end check. Only the CLI runs on the host. Neither the guest
// nor any external service chooses the destination for the loopback tests.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createSocket } from 'node:dgram';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { bytes, data, mem, store, program } from './pe-fixture.mjs';

const cli = process.argv[2] || '../target/debug/stratum32-cli' + (process.platform === 'win32' ? '.exe' : '');
const exec = promisify(execFile);
const local = '127.0.0.1';
function guest(tcp, port) {
  return program({
    kernel32: ['ExitProcess'],
    ws2_32: ['WSAStartup', 'socket', 'connect', 'send', 'recv', 'closesocket', 'WSACleanup'],
  }, ({emit,buf,call}) => {
    const peer = data + 408, h = data + 432, message = data + 440, dst = data + 456;
    buf.writeUInt16LE(2,408);
    buf.writeUInt16BE(port,410);
    buf.set([127,0,0,1],412);
    buf.write('Q',440);
    call('WSAStartup',0x202,data);
    call('socket',2,tcp ? 1 : 2,tcp ? 6 : 17);
    emit(...store(h));
    call('connect',mem(h),peer,16);
    call('send',mem(h),message,1,0);
    call('recv',mem(h),dst,1,0);
    call('closesocket',mem(h));
    call('WSACleanup');
    // ExitProcess(received byte != 'A')
    emit(0x31,0xc0,0x80,0x3d,...bytes(dst),0x41,0x0f,0x95,0xc0);
    call('ExitProcess',[0x50]);
  });
}

for (const proto of ['tcp','udp']) {
  const tcp = proto === 'tcp';
  const seen = [];
  const server = tcp ? createServer(s => {
    s.on('error', () => s.destroy());
    s.on('data', b => { seen.push(b.toString()); s.end('A'); });
  }) : createSocket('udp4');
  if (tcp) server.listen(0,local);
  else {
    server.on('message', (b,r) => { seen.push(b.toString()); server.send('A',r.port,local); });
    server.bind(0,local);
  }
  await once(server,'listening');
  const dir = mkdtempSync(join(tmpdir(),'stratum32-test-'));
  try {
    const port = server.address().port;
    const path = join(dir,proto+'.exe');
    writeFileSync(path,guest(tcp,port));
    await exec(cli,['--allow-'+proto,local+':'+port,path],{timeout:8000});
    assert.deepEqual(seen,['Q']);
    await assert.rejects(() => exec(cli,[path],{timeout:8000}), e => e.code === 1);
    assert.deepEqual(seen,['Q']);
    await exec(cli,['--network-full',path],{timeout:8000});
    assert.deepEqual(seen,['Q','Q']);
    console.log(proto, 'PE32 fixed peer, full access and default denial passed.');
  } finally {
    server.close();
    rmSync(dir,{recursive:true,force:true});
  }
}
