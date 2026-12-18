"""Stable ids for in-memory subscribers."""

class _AnonymousSubscriber:
    async def on_event(self, event):
        raise RuntimeError("always fails")


class TestSubscriberIdIsStable:
    def test_subscribe_assigns_a_generated_id(self):
        from apcore_kit.runtime.events import EventEmitter, _get_subscriber_id

        sub = _AnonymousSubscriber()
        EventEmitter().subscribe(sub)

        sid = _get_subscriber_id(sub)
        assert isinstance(sid, str)
        assert "0x" not in sid, f"the id embeds a heap address: {sid!r}"
        assert sid.startswith("anonymous-"), sid

    def test_two_subscribers_get_distinct_ids(self):
        from apcore_kit.runtime.events import EventEmitter, _get_subscriber_id

        emitter = EventEmitter()
        a, b = _AnonymousSubscriber(), _AnonymousSubscriber()
        emitter.subscribe(a)
        emitter.subscribe(b)

        assert _get_subscriber_id(a) != _get_subscriber_id(b)

    def test_a_declared_id_is_never_overwritten(self):
        from apcore_kit.runtime.events import EventEmitter, _get_subscriber_id

        sub = _AnonymousSubscriber()
        sub.subscriber_id = "host-subscriber"
        EventEmitter().subscribe(sub)

        assert _get_subscriber_id(sub) == "host-subscriber"

    def test_the_id_is_stable_across_reads(self):
        from apcore_kit.runtime.events import EventEmitter, _get_subscriber_id

        sub = _AnonymousSubscriber()
        EventEmitter().subscribe(sub)

        assert _get_subscriber_id(sub) == _get_subscriber_id(sub)


