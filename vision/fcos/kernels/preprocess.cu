// FCOS preprocessing kernel for fcos_native (independently authored, synthetic-tested).
// SPDX-License-Identifier: Apache-2.0 OR MIT
// Same arithmetic as the kernel of the same name in the optional gpu_cuda package; kept here so this package
// builds and runs without it.

// hwc_bgr_u8_to_chw_rgb_tvnorm_f32: torchvision-exact input transform for a (1,3,PH,PW) batch:
//   out[c][y][x] = ((v / 255) - mean[c]) / std[c]   for y < height, x < width   (IEEE div/sub, no contraction)
//   out[c][y][x] = 0                                 in the padding (y >= height or x >= width)
// which is what `torch.from_numpy(bgr[..., ::-1]).float().div(255)` followed by GeneralizedRCNNTransform.normalize and
// batch_images (zero pad to a multiple of 32) computes when the resize scale is exactly 1.
extern "C" __global__ void hwc_bgr_u8_to_chw_rgb_tvnorm_f32(
    const unsigned char* __restrict__ src, unsigned int width, unsigned int height, unsigned int src_stride,
    unsigned int pad_w, unsigned int pad_h, float m0, float m1, float m2, float s0, float s1, float s2,
    float* __restrict__ dst) {
  unsigned int x = blockIdx.x * blockDim.x + threadIdx.x;
  unsigned int y = blockIdx.y * blockDim.y + threadIdx.y;
  if (x >= pad_w || y >= pad_h) return;
  size_t plane = (size_t)pad_w * pad_h, o = (size_t)y * pad_w + x;
  if (x >= width || y >= height) { dst[o] = 0.f; dst[plane + o] = 0.f; dst[2 * plane + o] = 0.f; return; }
  const unsigned char* p = src + (size_t)y * src_stride + (size_t)x * 3u;
  dst[o]             = __fdiv_rn(__fsub_rn(__fdiv_rn((float)p[2], 255.f), m0), s0);
  dst[plane + o]     = __fdiv_rn(__fsub_rn(__fdiv_rn((float)p[1], 255.f), m1), s1);
  dst[2 * plane + o] = __fdiv_rn(__fsub_rn(__fdiv_rn((float)p[0], 255.f), m2), s2);
}
