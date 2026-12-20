.PHONY: start stop restart status logs enable-schedule disable-schedule test

start:
	./scripts/ts-jukebox-ctl start

stop:
	./scripts/ts-jukebox-ctl stop

restart:
	./scripts/ts-jukebox-ctl restart

status:
	./scripts/ts-jukebox-ctl status

logs:
	./scripts/ts-jukebox-ctl logs

enable-schedule:
	./scripts/ts-jukebox-ctl enable-schedule

disable-schedule:
	./scripts/ts-jukebox-ctl disable-schedule

test:
	cargo test
