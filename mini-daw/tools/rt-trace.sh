#!/bin/sh
# Traces mini-daw's audio thread with eBPF (bpftrace) and prints what makes
# it late: see "Finding clicks with eBPF" in mini-daw/README.md.
#
#   sudo mini-daw/tools/rt-trace.sh                 # the running mini-daw
#   sudo mini-daw/tools/rt-trace.sh -p 1234         # one process by PID
#   sudo mini-daw/tools/rt-trace.sh -b ./target/release/mini-daw
#   options: -l PCT   a block is late over PCT % of its time (default 80)
#            -w US    a wakeup is slow over US microseconds (default 300)
#            -n       print the script it would run and stop
#
# Needs root (or CAP_BPF + CAP_PERFMON) and bpftrace. Changes nothing on the
# system and nothing in mini-daw; Ctrl-C stops it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
pid=""
bin=""
late=80
wake=300
dry=""
while getopts "p:b:l:w:nh" opt; do
	case "$opt" in
	p) pid=$OPTARG ;;
	b) bin=$OPTARG ;;
	l) late=$OPTARG ;;
	w) wake=$OPTARG ;;
	n) dry=1 ;;
	*) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
	esac
done

case "$late$wake" in
*[!0-9]*) echo "rt-trace: -l and -w take whole numbers" >&2; exit 2 ;;
esac

if [ -z "$pid" ] && [ -z "$bin" ]; then
	pid=$(pgrep -x mini-daw | head -n 1 || true)
	if [ -z "$pid" ]; then
		echo "rt-trace: no mini-daw running; start it first, or give -p PID or -b PATH" >&2
		exit 1
	fi
fi
if [ -n "$pid" ] && [ -z "$bin" ]; then
	bin=$(readlink -f "/proc/$pid/exe") || { echo "rt-trace: no process $pid" >&2; exit 1; }
fi
[ -f "$bin" ] || { echo "rt-trace: no file $bin" >&2; exit 1; }
case "$bin" in
*[!A-Za-z0-9/._+-]*) echo "rt-trace: copy or link mini-daw to a path without spaces or special characters" >&2; exit 1 ;;
esac

if command -v nm >/dev/null 2>&1 && ! nm "$bin" 2>/dev/null | grep -q ' mini_daw_block_begin$'; then
	echo "rt-trace: $bin has no trace points. Build this version of mini-daw" >&2
	echo "  (release builds keep them; a build with strip = true loses them)" >&2
	exit 1
fi

script=$(sed -e "s|__BIN__|$bin|g" -e "s|__LATE_PCT__|$late|g" -e "s|__WAKE_US__|$wake|g" "$here/rt-trace.bt")
if [ -n "$dry" ]; then
	printf '%s\n' "$script"
	exit 0
fi
command -v bpftrace >/dev/null 2>&1 || {
	echo "rt-trace: bpftrace is not installed (Gentoo: emerge dev-debug/bpftrace)" >&2
	exit 1
}
if [ "$(id -u)" -ne 0 ]; then
	echo "rt-trace: needs root: sudo $0 $*" >&2
	exit 1
fi
if [ -n "$pid" ]; then
	exec bpftrace -p "$pid" -e "$script"
fi
exec bpftrace -e "$script"
