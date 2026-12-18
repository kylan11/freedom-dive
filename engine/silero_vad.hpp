#pragma once

#include "ggml-cpp.h"
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <fstream>
#include <stdexcept>
#include <string>

// Silero v5.1.2, 16 kHz. Graph reference: ggml-org/whisper.cpp, whisper_vad_build_graph.
class SileroVad {
    static constexpr int context = 64, window = 512, hidden = 128;
    ggml_backend_ptr cpu;
    ggml_context_ptr arena;
    ggml_cgraph *graph;
    ggml_tensor *input, *h, *cell, *prob;
    size_t used = 0;
    uint64_t first_id = 0;
    unsigned consecutive = 0;
    float last_prob = 0.0f;

    bool advance(const float *pcm, double *window_rms = nullptr) {
        auto *buf = static_cast<float *>(input->data);
        const size_t take = std::min(frame, window - used);
        std::copy_n(pcm, take, buf + context + used);
        used += take;
        if (used < window) return false;

        if (ggml_backend_graph_compute(cpu.get(), graph) != GGML_STATUS_SUCCESS)
            throw std::runtime_error("Silero VAD inference failed");
        last_prob = *static_cast<float *>(prob->data);
        if (window_rms) {
            double energy = 0;
            for (int i = context; i < window + context; ++i) energy += buf[i] * buf[i];
            *window_rms = std::sqrt(energy / window);
        }
        std::copy_n(buf + window, context, buf);
        used = frame - take;
        std::copy_n(pcm + take, used, buf + context);
        return true;
    }

    void build(const std::string &path) {
        auto *ctx = arena.get();
        std::ifstream in(path, std::ios::binary);
        auto check = [&](bool ok) {
            if (!ok) throw std::runtime_error("Missing or invalid Silero VAD model " + path +
                                              ". Run scripts/install.sh or set FREEDOM_DIVE_VAD_MODEL.");
        };
        auto expect = [&](int32_t expected) {
            int32_t n;
            check(in.read(reinterpret_cast<char *>(&n), sizeof n) && n == expected);
        };
        auto name = [&](const std::string &expected) {
            std::string value(expected.size(), '\0');
            check(in.read(value.data(), value.size()) && value == expected);
        };
        expect(GGML_FILE_MAGIC);
        expect(10);
        name("silero-16k");
        for (int n : {5, 1, 2, window, context, 4}) expect(n);
        constexpr int channels[] = {129, 128, 64, 64, 128};
        for (int i = 0; i < 4; ++i) {
            expect(channels[i]);
            expect(channels[i+1]);
            expect(3);
        }
        for (int n : {hidden, hidden, hidden, 1}) expect(n);

        // Validate the pinned file's shapes before any allocation or graph operation.
        auto load = [&](std::string key, ggml_type type, std::initializer_list<int64_t> shape) {
            key = "_model." + key;
            expect(shape.size());
            expect(key.size());
            expect(type);
            for (auto dim : shape) expect(dim);
            name(key);
            auto *t = shape.size() ? ggml_new_tensor(ctx, type, shape.size(), shape.begin())
                                   : ggml_new_tensor_1d(ctx, type, 1);
            check(bool(in.read(static_cast<char *>(t->data), ggml_nbytes(t))));
            return t;
        };
        ggml_tensor *weights[4], *bias[4];
        for (int i = 0; i < 4; ++i) {
            auto prefix = "encoder." + std::to_string(i) + ".reparam_conv.";
            weights[i] = load(prefix + "weight", GGML_TYPE_F16, {3, channels[i], channels[i+1]});
            bias[i] = load(prefix + "bias", GGML_TYPE_F32, {channels[i+1]});
        }
        auto *wi = load("decoder.rnn.weight_ih", GGML_TYPE_F32, {hidden, 4*hidden});
        auto *wh = load("decoder.rnn.weight_hh", GGML_TYPE_F32, {hidden, 4*hidden});
        auto *bi = load("decoder.rnn.bias_ih", GGML_TYPE_F32, {4*hidden});
        auto *bh = load("decoder.rnn.bias_hh", GGML_TYPE_F32, {4*hidden});
        auto *out = load("decoder.decoder.2.weight", GGML_TYPE_F16, {hidden});
        auto *offset = load("decoder.decoder.2.bias", GGML_TYPE_F32, {});
        auto *basis = load("stft.forward_basis_buffer", GGML_TYPE_F16, {256, 1, 258});
        check(in.peek() == EOF);

        input = ggml_new_tensor_2d(ctx, GGML_TYPE_F32, context + window, 1);
        h = ggml_new_tensor_1d(ctx, GGML_TYPE_F32, hidden);
        cell = ggml_new_tensor_1d(ctx, GGML_TYPE_F32, hidden);
        graph = ggml_new_graph(ctx);
        // Streaming supplies the left context. Only the right edge needs reflection.
        auto *stft = ggml_conv_1d(ctx, basis, ggml_pad_reflect_1d(ctx, input, 0, context), 128, 0, 1);
        auto *real = ggml_view_2d(ctx, stft, 4, 129, stft->nb[1], 0);
        auto *imag = ggml_view_2d(ctx, stft, 4, 129, stft->nb[1], 129 * stft->nb[1]);
        auto *x = ggml_sqrt(ctx, ggml_add(ctx, ggml_sqr(ctx, real), ggml_sqr(ctx, imag)));
        for (int i = 0; i < 4; ++i) {
            x = ggml_conv_1d(ctx, weights[i], x, i == 1 || i == 2 ? 2 : 1, 1, 1);
            x = ggml_relu(ctx, ggml_add(ctx, x, ggml_reshape_3d(ctx, bias[i], 1, channels[i+1], 1)));
        }
        x = ggml_reshape_1d(ctx, x, hidden);
        auto *gates = ggml_add(ctx, ggml_add(ctx, ggml_mul_mat(ctx, wi, x), bi),
                                   ggml_add(ctx, ggml_mul_mat(ctx, wh, h), bh));
        auto gate = [&](int i) {
            auto *v = ggml_view_1d(ctx, gates, hidden, i * hidden * sizeof(float));
            return i == 2 ? ggml_tanh(ctx, v) : ggml_sigmoid(ctx, v);
        };
        auto *next = ggml_add(ctx, ggml_mul(ctx, gate(1), cell), ggml_mul(ctx, gate(0), gate(2)));
        auto *state = ggml_mul(ctx, gate(3), ggml_tanh(ctx, next));
        ggml_build_forward_expand(graph, ggml_cpy(ctx, next, cell));
        ggml_build_forward_expand(graph, ggml_cpy(ctx, state, h));
        prob = ggml_sigmoid(ctx, ggml_add(ctx, ggml_mul_mat(ctx, out, ggml_relu(ctx, state)), offset));
        ggml_build_forward_expand(graph, prob);
    }

public:
    static constexpr size_t frame = 320;
    uint64_t onset = 0;

    explicit SileroVad(const std::string &path)
        : cpu(ggml_backend_init_by_type(GGML_BACKEND_DEVICE_TYPE_CPU, nullptr)),
          arena(ggml_init({4 * 1024 * 1024, nullptr, false})) {
        if (!cpu || !arena) throw std::runtime_error("Silero VAD needs the ggml CPU backend");
        auto reg = ggml_backend_dev_backend_reg(ggml_backend_get_device(cpu.get()));
        auto threads = reinterpret_cast<ggml_backend_set_n_threads_t>(
            ggml_backend_reg_get_proc_address(reg, "ggml_backend_set_n_threads"));
        if (threads) threads(cpu.get(), 1);
        build(path);
        reset();
    }

    void reset() {
        for (auto *t : {input, h, cell}) std::memset(t->data, 0, ggml_nbytes(t));
        used = consecutive = 0;
        first_id = onset = 0;
        last_prob = 0.0f;
    }

    float probability() const { return last_prob; }

    bool push(const float *pcm, uint64_t id) {
        if (!used) first_id = id;
        double rms = 0;
        if (!advance(pcm, &rms)) return false;
        if (last_prob >= 0.65f && rms >= 0.0018) {
            if (!consecutive) onset = first_id;
            ++consecutive;
        } else {
            consecutive = 0;
            onset = 0;
        }
        first_id = id;
        return consecutive >= 4;
    }

    float track(const float *pcm) {
        advance(pcm);
        return last_prob;
    }
};
