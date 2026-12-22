CC      ?= cc
CFLAGS  ?= -O2 -g -Wall -Wextra -std=gnu11
CPPFLAGS += -Iinclude

probe: src/probe.c include/kbase_uapi.h
	$(CC) $(CPPFLAGS) $(CFLAGS) -o $@ src/probe.c

clean:
	rm -f probe

.PHONY: clean
