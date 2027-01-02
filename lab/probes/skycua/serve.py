#!/usr/bin/env python3
"""skycua-serve with the backbone in 4 bits, for one 24 GB card (lab 98).

    python serve.py --model DIR [--port 8000] [any option of skycua-serve]

Needs SkyCUA with its `inference` extra, and bitsandbytes. The policy (LoRA,
slots, heads) and the vision tower stay as they are; only the language model's
linear layers are quantized, while they load. The worker is a new process
that imports this file again, so the change is made at import.

SkyCUA's prompts also tell the model that this computer's password is
"password", as on the machines it was tested on. Here they say that it is
unavailable, as they do for phones.

And a slow step ends once Cube hangs up, which it does when you write or pause.
skycua-serve would finish it first, and the next request would wait. It also
writes 1024 tokens at most, once: in 4 bits a 3090 writes 13 a second, and
SkyCUA's own limit of 8192 would be ten minutes. The fast step is then taken.
"""
import asyncio
import os
import sys
import tempfile

os.environ.setdefault("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True")
# What doesn't stand being quantized, or is no plain linear layer.
WHOLE = ["lm_head", "visual", "in_proj_a", "in_proj_b"]


def quantize():
    import torch
    from transformers import BitsAndBytesConfig, Qwen3_5ForConditionalGeneration as Backbone

    load = Backbone.from_pretrained.__func__
    config = BitsAndBytesConfig(load_in_4bit=True, bnb_4bit_quant_type="nf4", bnb_4bit_use_double_quant=True,
                                bnb_4bit_compute_dtype=torch.bfloat16, llm_int8_skip_modules=WHOLE)
    Backbone.from_pretrained = classmethod(lambda cls, path, **k: load(cls, path, **{**k, "quantization_config": config, "device_map": {"": 0}}))


def forget_password():
    from skycua import native_protocol
    from skycua.serving.policy import LocalPolicy

    load, system = LocalPolicy.__init__, native_protocol.xml_system
    line = "The password of the computer is {}."

    def loaded(self, *args, **kwargs):
        # Loading checks the prompts against the ones the model was trained with.
        load(self, *args, **kwargs)
        native_protocol.xml_system = lambda *a, **k: system(*a, **k).replace(line.format("password"), line.format("unavailable"), 1)

    LocalPolicy.__init__ = loaded


def left():
    """The last request whose client hung up."""
    try:
        with open(os.environ["SKYCUA_LEFT"]) as f:
            return f.read()
    except OSError:
        return None


def note_left():
    """In the router, which sees the connection. For a single worker it doesn't
    look at it itself. A request that was answered is noted too: no harm done."""
    from skycua.serving import server

    read, watches = server._read, set()

    async def watch(request, name):
        while (await request.receive())["type"] != "http.disconnect":
            pass
        with open(os.environ["SKYCUA_LEFT"], "w") as f:
            f.write(name)

    async def reads(request):
        body = await read(request)
        task = asyncio.create_task(watch(request, body.request_id))
        watches.add(task)
        task.add_done_callback(watches.discard)
        return body

    server._read = reads


def stop_when_left():
    """In the worker, which writes the answer."""
    import torch
    from skycua.serving.policy import LocalPolicy
    from transformers import Qwen3_5ForConditionalGeneration as Backbone, StoppingCriteria

    act, write, now = LocalPolicy.act, Backbone.generate, [None]

    class Left(StoppingCriteria):
        def __call__(self, ids, scores, **_):
            return torch.full((ids.shape[0],), bool(now[0]) and left() == now[0], device=ids.device, dtype=torch.bool)

    def acts(self, request):
        now[0] = request.request_id
        return act(self, request)

    def generate(self, *args, stopping_criteria=None, **kwargs):
        return write(self, *args, stopping_criteria=[*(stopping_criteria or []), Left()], **kwargs)

    LocalPolicy.act, Backbone.generate = acts, generate


def keep_short():
    from skycua.serving import policy, sampling

    sampling.default_budget = lambda mode: 1024
    policy.SlowTurn.retry = lambda *_: None


if __name__ == "__mp_main__":
    quantize()
    keep_short()
    forget_password()
    stop_when_left()

if __name__ == "__main__":
    os.environ["SKYCUA_LEFT"] = os.path.join(tempfile.mkdtemp(prefix="skycua-"), "left")
    from skycua.serving.launch import main

    note_left()
    if "--backend" not in sys.argv:
        sys.argv += ["--backend", "transformers"]
    main()
