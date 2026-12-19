// Synthetic, independently authored image-layout kernels for the CUDA probe.
// SPDX-License-Identifier: Apache-2.0 OR MIT
// hwc_bgr_u8_to_chw_rgb_u8: interleaved BGR (row stride in bytes, may exceed W*3)
//   -> planar RGB u8. Byte-exact against a CPU oracle.
// hwc_bgr_u8_to_chw_rgb_f32: same layout change plus out = fma(v, scale[c], bias[c]),
//   explicitly fused so a CPU oracle using fmaf() is bit-exact.
extern "C" __global__ void hwc_bgr_u8_to_chw_rgb_u8(
    const unsigned char* __restrict__ src, unsigned int width, unsigned int height,
    unsigned int src_stride, unsigned char* __restrict__ dst) {
  unsigned int x = blockIdx.x * blockDim.x + threadIdx.x;
  unsigned int y = blockIdx.y * blockDim.y + threadIdx.y;
  if (x >= width || y >= height) return;
  const unsigned char* p = src + (size_t)y * src_stride + (size_t)x * 3u;
  size_t plane = (size_t)width * height, o = (size_t)y * width + x;
  dst[o] = p[2]; dst[plane + o] = p[1]; dst[2 * plane + o] = p[0];
}

extern "C" __global__ void hwc_bgr_u8_to_chw_rgb_f32(
    const unsigned char* __restrict__ src, unsigned int width, unsigned int height,
    unsigned int src_stride, float s0, float s1, float s2, float b0, float b1, float b2,
    float* __restrict__ dst) {
  unsigned int x = blockIdx.x * blockDim.x + threadIdx.x;
  unsigned int y = blockIdx.y * blockDim.y + threadIdx.y;
  if (x >= width || y >= height) return;
  const unsigned char* p = src + (size_t)y * src_stride + (size_t)x * 3u;
  size_t plane = (size_t)width * height, o = (size_t)y * width + x;
  dst[o]             = __fmaf_rn((float)p[2], s0, b0);
  dst[plane + o]     = __fmaf_rn((float)p[1], s1, b1);
  dst[2 * plane + o] = __fmaf_rn((float)p[0], s2, b2);
}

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
