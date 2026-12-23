#!/bin/sh
# Checks the Linux ABI with programs that use threads, futexes, pipes, poll,
# memory maps and sockets: one in C (musl), one in Rust and one in Go, all
# static, and one in C linked dynamically against glibc (the image carries
# Debian's glibc, see tools/linux/debroot.py), built here from
# scripts/linux/. Two more check what Android's own system needs: the
# binder driver (its IPC) with two processes, /dev/ashmem (its shared
# memory) and shared mappings of files (its property areas); one more
# timerfd and signalfd (init's main loop), edge-triggered epoll and short
# sleeps (Firefox's event loop); one more the language programs get
# (glibc's Italian locale, the translations of glibc and GTK); one more
# the vector registers (AVX state across threads and in signal frames); one
# more the DRM interfaces of the AMD and Intel GPUs (amdgpu, i915), on test
# devices that run nothing. Each is
# skipped (and noted) when its compiler is missing. A web server on this
# machine answers their requests at 10.0.2.2.
#
# EXTRA=<folder> also copies the programs in it (for example ripgrep, fd,
# bat built for x86_64-unknown-linux-musl) and runs `<name> --version`.
#
# Usage: scripts/test-linux.sh <image>    (VERBOSE=1 prints the session)
set -u
IMAGE=$(realpath "${1:?usage: test-linux.sh <image>}")
HERE=$(cd "$(dirname "$0")" && pwd)
JUSTTOOL=${JUSTTOOL:-$HERE/../tools/target/release/justtool}
WORK=$(mktemp -d)
PID=
cleanup() { [ -n "$PID" ] && kill "$PID" 2>/dev/null; cp -f "$WORK/out.txt" "$HERE/../build/test-linux-out.txt" 2>/dev/null; rm -rf "$WORK"; }
trap cleanup EXIT
cp --sparse=always "$IMAGE" "$WORK/justos.img" || exit 2
cd "$WORK"
"$JUSTTOOL" fs justos.img mkdir /home/lt >/dev/null 2>&1
put() { "$JUSTTOOL" fs justos.img put "$1" "/home/lt/$2" >/dev/null; }

PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
mkdir www && echo "hello from the host" > www/hello.txt
(cd www && exec python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1) & PID=$!

C=0; R=0; G=0; D=0; B=0; A=0; M=0; T=0; L=0; V=0; BM=0; PI=0; MR=0; PV=0; P2=0; MX=0; JC=0; DG=0
if command -v musl-gcc >/dev/null 2>&1 && musl-gcc -static -O2 -o ct "$HERE/linux/threads-net.c" -lpthread 2>/dev/null; then
    strip ct; put ct ct && C=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o dt "$HERE/linux/dyn-test.c" 2>/dev/null; then
    strip dt; put dt dt && D=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o bt "$HERE/linux/binder-test.c" 2>/dev/null; then
    strip bt; put bt bt && B=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o am "$HERE/linux/ashmem-test.c" 2>/dev/null; then
    strip am; put am am && A=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o bm "$HERE/linux/bindmount-test.c" 2>/dev/null; then
    strip bm; put bm bm && BM=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o pm "$HERE/linux/pimutex-test.c" -lpthread 2>/dev/null; then
    strip pm; put pm pm && PI=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o mr "$HERE/linux/mremap-test.c" 2>/dev/null; then
    strip mr; put mr mr && MR=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o mx "$HERE/linux/mtexec-test.c" -lpthread 2>/dev/null; then
    strip mx; put mx mx && MX=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o jc "$HERE/linux/jobctl-test.c" 2>/dev/null; then
    strip jc; put jc jc && JC=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o pv "$HERE/linux/pvm-test.c" 2>/dev/null; then
    strip pv; put pv pv && PV=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o p2 "$HERE/linux/preadv-test.c" 2>/dev/null; then
    strip p2; put p2 p2 && P2=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o ms "$HERE/linux/mapshared-test.c" 2>/dev/null; then
    strip ms; put ms ms && M=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o ft "$HERE/linux/fdtimer-test.c" 2>/dev/null; then
    strip ft; put ft ft && T=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o lc "$HERE/linux/locale-test.c" 2>/dev/null; then
    strip lc; put lc lc && L=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -static -O2 -o dg "$HERE/linux/amdgpu-test.c" 2>/dev/null; then
    strip dg; put dg dg && DG=1
fi
if command -v gcc >/dev/null 2>&1 && gcc -O2 -o av "$HERE/linux/avx-test.c" -lpthread 2>/dev/null; then
    strip av; put av av && V=1
fi
if command -v cargo >/dev/null 2>&1 && rustup target list --installed 2>/dev/null | grep -q x86_64-unknown-linux-musl; then
    mkdir -p rt/src && cp "$HERE/linux/rust-test.rs" rt/src/main.rs
    printf '[package]\nname = "rt"\nversion = "0.1.0"\nedition = "2021"\n[profile.release]\nstrip = true\n' > rt/Cargo.toml
    (cd rt && cargo build --release --target x86_64-unknown-linux-musl -q 2>/dev/null) && put rt/target/x86_64-unknown-linux-musl/release/rt rtest && R=1
fi
if command -v go >/dev/null 2>&1; then
    mkdir -p gt && cp "$HERE/linux/go-test.go" gt/main.go && printf 'module gt\ngo 1.21\n' > gt/go.mod
    (cd gt && CGO_ENABLED=0 go build -ldflags="-s -w" -o ../gtest . 2>/dev/null) && put gtest gtest && G=1
fi
[ $C = 0 ] && echo "  note: musl-gcc missing, skipping the C program"
[ $R = 0 ] && echo "  note: Rust with x86_64-unknown-linux-musl missing, skipping the Rust program"
[ $G = 0 ] && echo "  note: Go missing, skipping the Go program"
[ $D = 0 ] && echo "  note: gcc missing, skipping the dynamically linked program"

{
    echo '@sleep 2'
    echo 'cd sys:/home/lt'
    [ $C = 1 ] && { echo "./ct 10.0.2.2 $PORT"; echo '@sleep 3'; }
    [ $R = 1 ] && { echo "./rtest 10.0.2.2:$PORT"; echo '@sleep 4'; }
    [ $G = 1 ] && { echo "./gtest http://10.0.2.2:$PORT/hello.txt"; echo '@sleep 8'; }
    [ $D = 1 ] && { echo "./dt"; echo '@sleep 6'; }
    [ $B = 1 ] && { echo "./bt"; echo '@sleep 3'; }
    [ $A = 1 ] && { echo "./am"; echo '@sleep 2'; }
    [ $BM = 1 ] && { echo "./bm"; echo '@sleep 2'; }
    [ $PI = 1 ] && { echo "./pm"; echo '@sleep 4'; }
    [ $MR = 1 ] && { echo "./mr"; echo '@sleep 1'; }
    [ $PV = 1 ] && { echo "./pv"; echo '@sleep 1'; }
    [ $MX = 1 ] && { echo "./mx"; echo '@sleep 3'; }
    [ $JC = 1 ] && { echo "./jc"; echo '@sleep 3'; echo "./jc pg"; echo '@sleep 3'; echo "./jc tty"; echo '@sleep 2'; echo '@raw \032'; echo 'jobs'; echo 'fg'; echo '@sleep 2'; }
    [ $DG = 1 ] && { echo "gpu amd-prova"; echo "gpu intel-prova"; echo "./dg"; echo '@sleep 2'; }
    [ $P2 = 1 ] && { echo "./p2"; echo '@sleep 1'; }
    [ $M = 1 ] && { echo "./ms"; echo '@sleep 2'; }
    [ $T = 1 ] && { echo "./ft"; echo '@sleep 3'; }
    [ $L = 1 ] && { echo "./lc"; echo '@sleep 2'; }
    [ $V = 1 ] && { echo "./av"; echo '@sleep 4'; }
    if [ -n "${EXTRA:-}" ]; then
        for f in "$EXTRA"/*; do
            n=$(basename "$f"); put "$f" "$n"; echo "./$n --version"; echo '@sleep 3'
        done
    fi
    echo 'shutdown'
} > session.txt

{
    [ $C = 1 ] && printf '%s\n' 'ct: threads counter=400000' 'ct: poll=1 revents=1 data=pipe-ok' 'ct: mmap=mapped file contents' 'ct: big reservation ok 3' 'ct: http body=hello from the host' 'ct: getaddrinfo localhost=0'
    [ $R = 1 ] && printf '%s\n' 'rt: threads total=4999999' 'rt: file rust file' 'rt: http hello from the host' 'rt: slept true'
    [ $G = 1 ] && printf '%s\n' 'gt: goroutines sum 3599982' 'gt: slept true' 'gt: http 200 hello from the host'
    [ $D = 1 ] && printf '%s\n' 'dt: glibc 2.' 'dt: threads 400000' 'dt: dlopen cos(0)=1.0' 'dt: argv0 dt' \
        'dt: fork pipe=hello exit=7 global=1' 'dt: fork shares children=5 ok=5 parent=1' \
        'dt: child says vforked home=/home' 'dt: vfork exit=3' \
        'dt: child says spawned home=/home' 'dt: spawn err=0 exit=3' 'dt: spawn missing=2' \
        'dt: shebang ./dt-script' 'dt: script err=0 exit=4' 'dt: link exe real=1' 'dt: no children -1 errno=10' \
        'dt: signal usr1=1' 'dt: siginfo pid=1' 'dt: blocked 0 pending 1 after 1' 'dt: sigtimedwait 12 handler 1' \
        'dt: segv caught 1 addr=0x10' 'dt: signal in a loop 1' 'dt: read interrupted 1' 'dt: read restarted R' \
        'dt: sigchld 1 suspend 1 exit=5' 'dt: killed by 15, abort 6' 'dt: sigpipe 13' \
        'dt: socketpair pong 4 exit=0' 'dt: fd passed 1 12 hello via fd exit=0' \
        'dt: unix server 0 0 peerlen=2 cred=1 got hi exit=7 sock=1' 'dt: unix bind busy 98 unlink 0 again 0' \
        'dt: unix refused 111 missing 2' 'dt: seqpacket 2 3 dgram 2 trunc 1' 'dt: dgram 4 from @dt-b len=7' \
        'dt: shut_rd recv=0 woke=1 peer=32 poll=1' 'dt: unix eagain 11 eof 0 epipe 32 hup 1' \
        'dt: memfd shared pread=shared child=child was here seal=1 link=/memfd:dt (deleted)' 'dt: shared anon 42' \
        'dt: memfd passed from the child exit=0' 'dt: shm_open hello 11 again 2' \
        'dt: nofile finite=1' 'dt: dup2 survives exec sock=1 cloexec=0' 'dt: dup2 exec got k exit=5' \
        'dt: proc fd 50=1 1=1 close_range 0 closed=1' 'dt: pshared semaphore exit=6' 'dt: named semaphore 1 wait any 1 exit=9' 'dt: pidfd 0 0 1 0 sig=15 pid=1' \
        "dt: inotify CaMaWaFaTbm'd'i'Db cookie=1 poll=1 again=1 rm=0 ignored=1" \
        'dt: seccomp probe=1 nnp=1 set=0,0 getpid=-1/88 getppid=4242 sys=110,1,9,1,1,1 gettid=66 prio=33,20 thread=77,1 mode=2' \
        'dt: seccomp kill 31' 'dt: strict write' 'dt: seccomp exit=0 strict 9' \
        'dt: ns user=0 changed=1 unmapped=65534 setgroups=0 maps=0,0 again=-1 ids=0,0 caps=1' \
        'dt: chroot helper=0 cwd=/ inside=0 up=0 nested=1' 'dt: chroot fdinfo helper=0 none=3 out=3' \
        'dt: capset drop=0 chroot=1 back=0 none=0 up=1 now=0' \
        'dt: ns more=0 pid=1 ppid=0 child=2 nspid=1 host=0,dt-sandbox net=101 abstract=111' \
        'dt: ns waited=1 gone=1 ended=12' \
        'dt: locks flock 0 11 0 record 0 11 0 0 child=0 ofd 0 11 0' \
        'dt: prompt wake pipe=1 unix=1 futex=1'
    [ $B = 1 ] && printf '%s\n' 'bt: version 8 nowrite=1' 'bt: ping ping pid=1 euid=1 e=0 busy=1' \
        'bt: register handle=1 type=1 increfs=1 acquire=1 e=0' 'bt: nested reply=via-nested-ok/0 e=0' \
        'bt: fd got=via binder fd n=13 new=1 cloexec=1 e=0' 'bt: oneway sum=6 order=123 e=0' \
        'bt: sg got=scatter-gather len=15 inarea=1 e=0' 'bt: home type=binder ptr=0x1234 cookie=0x5678 e=0' \
        'bt: dead cookie=0xdead clear=1 spawn=1' 'bt: done deadcall=-1 exit=0'
    [ $A = 1 ] && printf '%s
' 'am: open chr=1 same=1' 'am: region name=justos-region size=10000 early=1 e=0'         'am: map got=from the parent toobig=1 resize=1 pin=0/0/1' 'am: private zero=1'         'am: shared child=0 back=from the child' 'am: mask=1 back=1 denied=1 ro=from the parent e=0'         'am: done bootid=1'
    [ $PI = 1 ] && printf '%s\n' 'pi: counter=400000' 'pi: trylock busy=1' 'pi: robust ownerdead=1 consistent=0'
    [ $MR = 1 ] && printf '%s\n' 'mr: taken=12 grown=1 unmapped=14 low32=1'
    [ $MX = 1 ] && printf '%s\n' 'mx: from a thread argc=3 tid=pid 1 kept=kept' 'mx: from main tid=pid 1'
    [ $JC = 1 ] && printf '%s\n' 'jc: stop, continue, tstp, kill ok' 'jc: process groups ok' 'jz: waiting for Ctrl+Z' \
        'jc suspended (fg brings it back' ' stopped  ./jc' 'jz: back after fg'
    [ $PV = 1 ] && printf '%s\n' 'pvm: read=1 unmapped=14 write=1 readonly=14'
    [ $P2 = 1 ] && printf '%s\n' 'pv2: wrote=11 pos=0 v2=4 read=15 head=[v2] tail=hello world'
    [ $BM = 1 ] && printf '%s\n' 'bm: mounts 0 0 0 0 0 missing=2' \
        'bm: chroot 0 0 cwd=/home read=from outside n=12' 'bm: etc=inside devnull=1 proc=1' 'bm: mkdir 0 0 0 dir=1' \
        'bm: umount 0 gone=2 again=22' 'bm: done exit=7 parent=2'
    [ $M = 1 ] && printf '%s\n' 'ms: reader exit=0 woken=1' 'ms: child wrote=from the child' \
        'ms: pread=second mapped=by pwrite msync=0' 'ms: done zero=1 back=kept'
    [ $T = 1 ] && printf '%s\n' 'tf: armed ready=1 ticks=1 waited=1 interval=20 eagain=1' \
        'tf: periodic more=1 quiet=1 abs=1 late=1' 'sf: chld epoll=1 size=128 signo=17 status=7 pidok=1' \
        'sf: usr1 signo=10 code=0 pidok=1' 'sf: done usr2=1 left=1 back=1' \
        'et: eventfd first=1 again=0 level=2 more=1 mod=1 pipe=1,0,1' 'ns: short sleeps wait=1 select=1'
    # The image's Linux tree has the default English locale (LINUX_LOCALES),
    # so the program gets it; without it LANG would be C.UTF-8.
    [ $L = 1 ] && printf '%s\n' 'lc: LANG=en_US.UTF-8 set=en_US.UTF-8' 'lc: codeset=UTF-8 number=1,234,567.89' \
        'lc: date=Friday 20 November 2026' 'lc: error=No such file or directory' 'lc: gtk=_Cancel Recent'
    # With AVX (QEMU=... -cpu max, or KVM) it checks more; either way:
    [ $DG = 1 ] && printf '%s\n' 'dg: amdgpu 77 checks ok' 'dg: i915 29 checks ok'
    [ $V = 1 ] && echo 'av: done ok'
} > expect.txt

STEP_WAIT=${STEP_WAIT:-2} "$HERE/test.sh" justos.img session.txt > out.txt 2>&1
STATUS=$?
FAILED=0
while IFS= read -r pattern; do
    [ -z "$pattern" ] && continue
    grep -Fq -- "$pattern" out.txt || { printf '  missing: %s\n' "$pattern"; FAILED=1; }
done < expect.txt
grep -q "unimplemented syscall\|stopped:" out.txt && grep "unimplemented syscall\|stopped:" out.txt | sed 's/^/  /' | head -5
[ $STATUS -ne 0 ] && { echo "  the kernel stopped"; FAILED=1; }
[ "${VERBOSE:-0}" = 1 ] && cat out.txt
[ $FAILED = 0 ] && echo "  ok    linux ($(grep -c . expect.txt) checks, c=$C rust=$R go=$G glibc=$D binder=$B ashmem=$A mapshared=$M timerfd=$T locale=$L avx=$V)"
exit $FAILED
