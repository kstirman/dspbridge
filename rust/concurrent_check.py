"""Gated extension of replacement_check. Uses the same Linux binary and CLI."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import threading
import time
import replacement_check as check


class Gate:
    def __init__(self, action):
        self.action=action
        self.claim=threading.Lock()
        self.enter=threading.Event()
        self.release=threading.Event()
        self.fail=None
        self.audio=None

    def block(self, server, action):
        if self.action!=action or not self.claim.acquire(blocking=False):
            return
        self.enter.set()
        try:
            check.require(self.release.wait(5), 'test did not release renderer gate')
            if action=='Play':
                # A synchronous Play callback opens the current stream before
                # the renderer can return its SOAP reply.
                self.audio=check.request(server.current)
        except Exception as error:
            self.fail=error


class Gated(check.Handler):
    def send(self, code, payload, mime, headers=None):
        holds = getattr(self.server, 'holds', None)
        if holds and self.path == '/minimserver/A.flac':
            holds[0].release()
            holds[1].wait(5)
        gate=getattr(self.server,'gate',None)
        if gate:
            if self.command=='POST':
                gate.block(self.server,self.headers.get('SOAPAction','').strip('"').split('#')[-1])
            elif self.path=='/minimserver/A.flac':
                gate.block(self.server,'source')
        super().send(code,payload,mime,headers)


@contextmanager
def block(server, method):
    server.gate=Gate(method)
    try:
        yield server.gate
    finally:
        server.gate.release.set()
        server.gate=None


def submit(base,action,expected=200,**fields):
    done=threading.Event()
    job=lambda: check.request(base+check.CONTROL,
            check.envelope(action,dict(InstanceID='0',**fields)),
            {'Content-Type':'text/xml','SOAPAction':f'"{check.AV}#{action}"',
             'User-Agent':'JPLAY/test'},expected,sent=done)
    return job,done


def exercise(server,target,base,lengths):
    def launch(action,expected=200,**fields):
        job,sent=submit(base,action,expected,**fields)
        answer=pool.submit(job)
        check.require(sent.wait(2),f'{action} send failed')
        return answer

    with ThreadPoolExecutor(5) as pool:
        check.command(base,'SetAVTransportURI',CurrentURI=target+'/minimserver/A.flac')
        with block(server,'Play') as gate:
            first=launch('Play',Speed='1')
            check.require(gate.enter.wait(3),'missing synchronous Play')
            additional=[launch('Play',Speed='1') for _ in range(3)]
            time.sleep(.15)
            gate.release.set()
            first.result(timeout=3)
            if gate.fail:
                raise gate.fail
            check.require(len(gate.audio)==44+lengths['A'],'synchronous pull incomplete')
            for reply in additional:
                reply.result(timeout=4)
        print('PASS synchronous Play opened A despite three competing mutations',flush=True)
        with block(server,'SetNextAVTransportURI') as gate:
            next_reply=launch('SetNextAVTransportURI',NextURI=target+'/minimserver/B.flac')
            check.require(gate.enter.wait(3),'missing SetNext')
            sent=threading.Event()
            pull=pool.submit(check.request,server.next_track,sent=sent)
            check.require(sent.wait(2),'no early B pull')
            time.sleep(.15)
            check.require(not pull.done(),'B answered before acceptance')
            current=pool.submit(check.request,server.current)
            check.require(len(current.result(timeout=1))==44+lengths['A'],'A blocked by B')
            gate.release.set()
            next_reply.result(timeout=3)
            check.require(len(pull.result(timeout=3))==44+lengths['B'],'B never completed')
            if gate.fail:
                raise gate.fail
        print('PASS early B waited for confirmation while A remained readable',flush=True)
        with block(server,'SetNextAVTransportURI') as gate:
            mark=len(server.actions)
            slow=launch('SetNextAVTransportURI',502,NextURI=target+'/minimserver/C.flac')
            check.require(gate.enter.wait(3),'missing delayed SetNext')
            pull=pool.submit(check.request,server.next_track)
            slow.result(timeout=3)
            check.require(len(pull.result(timeout=2))==44+lengths['C'],'lost early C')
            actions=server.actions[mark:]
            check.require(actions.count('SetNextAVTransportURI')==1 and 'GetMediaInfo' in actions,
                          'hanging setter was replayed or unverified')
        print('PASS hung reply reconciled once before reader expiry',flush=True)
        with block(server,'source') as gate:
            mark=len(server.actions)
            seek=launch('Seek',(409,502,503),Unit='REL_TIME',Target='0:00:01')
            check.require(gate.enter.wait(3),'seek did not enter source')
            stop=launch('Stop')
            time.sleep(.2)
            gate.release.set()
            seek.result(timeout=4)
            stop.result(timeout=4)
            if gate.fail:
                raise gate.fail
            actions=server.actions[mark:]
            check.require('Seek' not in actions and actions.count('Stop')==1,
                          f'stale seek dispatched {actions}')
        print('PASS Stop superseded held seek before dispatch',flush=True)
        check.command(base,'SetAVTransportURI',CurrentURI=target+'/minimserver/A.flac')
        server.holds = reached, release = threading.Semaphore(0), threading.Event()
        try:
            readers = []
            for _ in range(4):
                sent = threading.Event()
                readers.append(pool.submit(check.request, server.current, expected=(200,503), sent=sent))
                check.require(sent.wait(1), 'missing media request')
            # Three media workers are held and the fourth request is queued.
            for _ in range(3):
                check.require(reached.acquire(timeout=2), 'source transfer did not block')
            start = time.monotonic()
            launch('Stop').result(timeout=1)
            elapsed = time.monotonic() - start
            check.require(server.actions[-1]=='Stop' and all(not r.done() for r in readers),
                          'Stop did not reach renderer with held readers')
            print(f'PASS Stop with four pending pulls in {elapsed*1000:.2f} ms', flush=True)
        finally:
            release.set()
            server.holds = None
        for reader in readers:
            reader.result(timeout=5)


if __name__=='__main__':
    check.Handler=Gated
    check.run=exercise
    check.main()
