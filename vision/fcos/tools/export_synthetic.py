"""Synthetic FCOS model and frames for fcos_native GPU checks (no trained weights, no footage).

Exports torchvision's fcos_resnet50_fpn core (backbone + FPN + head; no transform, no postprocess) with seeded random
weights to ONNX (fp32, opset 17), in the layout the engine expects: images [1, 3, H, W] ->
cls_logits [1, A, C], bbox_regression [1, A, 4], bbox_ctrness [1, A, 1]. The classification prior bias is set to 0
(torchvision initialises it to log(0.01 / 0.99)), so a large share of anchors score above 0.25 and the postprocess
and NMS do real work. Frames are deterministic BGR patterns (gradients plus rectangles), W*H*3 bytes each.

Usage: python export_synthetic.py OUT_DIR [--frames N] [--width W] [--height H] [--classes C] [--seed S]
Writes OUT_DIR/synthetic_fcos.onnx, OUT_DIR/frames.u8 and OUT_DIR/synthetic.json (SHA-256 of both, settings).
Needs torch and torchvision (CPU is enough); the frames need only the standard library.
"""
import argparse
import hashlib
import json
import os

import torch
from torchvision.models.detection import fcos_resnet50_fpn


class Core(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.backbone, self.head = m.backbone, m.head

    def forward(self, x):
        feats = list(self.backbone(x).values())
        h = self.head(feats)
        return h["cls_logits"], h["bbox_regression"], h["bbox_ctrness"]


def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def frames(path, n, w, h, seed):
    rects = []
    state = seed * 2654435761 % (1 << 32) or 1
    for _ in range(n * 6):                      # xorshift32: the same bytes on every host and Python version
        vals = []
        for _ in range(7):
            state ^= (state << 13) & 0xFFFFFFFF
            state ^= state >> 17
            state ^= (state << 5) & 0xFFFFFFFF
            vals.append(state)
        rects.append(vals)
    with open(path, "wb") as f:
        for i in range(n):
            buf = bytearray(w * h * 3)
            for y in range(h):
                row = y * w * 3
                for x in range(0, w * 3, 3):
                    px = x // 3
                    buf[row + x] = (px + 3 * i) & 255
                    buf[row + x + 1] = (y + 5 * i) & 255
                    buf[row + x + 2] = ((px + y) // 2) & 255
            for r in rects[i * 6:(i + 1) * 6]:
                rw, rh = 16 + r[0] % (w // 4), 32 + r[1] % (h // 3)
                x0, y0 = r[2] % (w - rw), r[3] % (h - rh)
                col = (r[4] & 255, r[5] & 255, r[6] & 255)
                for y in range(y0, y0 + rh):
                    o = (y * w + x0) * 3
                    buf[o:o + rw * 3] = bytes(col) * rw
            f.write(buf)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--frames", type=int, default=24)
    ap.add_argument("--width", type=int, default=960)
    ap.add_argument("--height", type=int, default=540)
    ap.add_argument("--classes", type=int, default=3)
    ap.add_argument("--seed", type=int, default=20261219)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    torch.manual_seed(a.seed)
    m = fcos_resnet50_fpn(weights=None, weights_backbone=None, num_classes=a.classes).eval()
    with torch.no_grad():
        m.head.classification_head.cls_logits.bias.zero_()
    core = Core(m).eval()
    onnx = os.path.join(a.out, "synthetic_fcos.onnx")
    pad_h, pad_w = (a.height + 31) // 32 * 32, (a.width + 31) // 32 * 32
    torch.onnx.export(core, (torch.zeros(1, 3, pad_h, pad_w),), onnx, input_names=["images"],
                      output_names=["cls_logits", "bbox_regression", "bbox_ctrness"],
                      dynamic_axes={"images": {2: "h", 3: "w"}, "cls_logits": {1: "a"}, "bbox_regression": {1: "a"},
                                    "bbox_ctrness": {1: "a"}},
                      opset_version=17, do_constant_folding=True, dynamo=False)
    fr = os.path.join(a.out, "frames.u8")
    frames(fr, a.frames, a.width, a.height, a.seed)
    meta = dict(model="torchvision fcos_resnet50_fpn, random weights (seeded), cls prior bias 0", seed=a.seed,
                num_classes=a.classes, onnx_sha256=sha(onnx), frames=a.frames, width=a.width, height=a.height,
                frames_sha256=sha(fr), torch=torch.__version__, opset=17)
    with open(os.path.join(a.out, "synthetic.json"), "w") as f:
        json.dump(meta, f, indent=1)
    print(json.dumps(meta))


if __name__ == "__main__":
    main()
