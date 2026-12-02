# SPDX-License-Identifier: AGPL-3.0-or-later
ARG DEBIAN_IMAGE=debian:bookworm-slim@sha256:88200866dfff7ea7f5cbcb6ec7c8a701889efe6fe859fe64d6990e4b07ea4171
ARG GO_IMAGE=golang:1.27-bookworm@sha256:5cf287a799e6b94384bad13d16b14904c531f51ba65792237e122ce42b392f61
ARG HARMONY_RUNTIME_IMAGE=harmony-language-runtime:local
ARG TARGETARCH

FROM ${HARMONY_RUNTIME_IMAGE} AS runtime

FROM ${GO_IMAGE} AS build
ARG TARGETARCH
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOFLAGS=-trimpath
WORKDIR /build
COPY workloads/harness/image/go-env.sh consonance/harmony-linux/linux/patches/go/ /build/harness-go/
COPY workloads/faults/tests/disk-fail-once/go.mod workloads/faults/tests/disk-fail-once/main.go ./
RUN . /build/harness-go/go-env.sh \
    && go vet ./... \
    && GOOS=linux GOARCH="${TARGETARCH}" go build -buildvcs=false -ldflags="${HARNESS_GO_LDFLAGS}" \
        -o /out/disk-fail-once .

FROM ${DEBIAN_IMAGE} AS base-amd64
SHELL ["/bin/sh", "-euxc"]
COPY workloads/languages/reviewed/bookworm-x86_64.txt /etc/harmony/instruction-allowlist
RUN command -v mkfs.ext4

FROM scratch AS base-arm64
COPY --from=runtime /out/harness/root/ /

FROM base-${TARGETARCH}
COPY --from=build /out/disk-fail-once /opt/harmony/disk-fail-once
COPY workloads/faults/tests/disk-fail-once/bundle /etc/harmony/bundle
CMD ["/opt/harmony/disk-fail-once", "node"]
