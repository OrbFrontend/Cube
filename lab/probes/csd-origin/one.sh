#!/bin/bash
# one.sh PID TAG: window, AX dump tail and shot for one pid (lab 47).
cd ~; pid=$1
./envrun ./cube-csd windows 2>/dev/null | grep "pid *$pid "
./envrun ./cube-csd ax dump --pid $pid 2>&1 | tail -5
./envrun ./cube-csd shot --pid $pid /tmp/$2.png 2>&1 | grep window
