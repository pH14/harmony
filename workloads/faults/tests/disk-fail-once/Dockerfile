# SPDX-License-Identifier: AGPL-3.0-or-later
ARG DEBIAN_IMAGE=debian:bookworm-slim@sha256:88200866dfff7ea7f5cbcb6ec7c8a701889efe6fe859fe64d6990e4b07ea4171
ARG GO_IMAGE=golang:1.27-bookworm@sha256:5cf287a799e6b94384bad13d16b14904c531f51ba65792237e122ce42b392f61

FROM ${GO_IMAGE} AS build
ARG TARGETARCH
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOFLAGS=-trimpath
WORKDIR /build
COPY workloads/faults/tests/disk-fail-once/go.mod workloads/faults/tests/disk-fail-once/main.go ./
RUN go vet ./... \
    && GOOS=linux GOARCH="${TARGETARCH}" go build -buildvcs=false -o /out/disk-fail-once .

FROM ${DEBIAN_IMAGE}
SHELL ["/bin/sh", "-euxc"]
COPY workloads/languages/reviewed/bookworm-x86_64.txt /tmp/harmony-base-review
RUN if [ "$(uname -m)" = x86_64 ]; then \
        mkdir -p /etc/harmony && cp /tmp/harmony-base-review /etc/harmony/instruction-allowlist; \
    fi && rm /tmp/harmony-base-review \
    && command -v mkfs.ext4
COPY --from=build /out/disk-fail-once /opt/harmony/disk-fail-once
COPY workloads/faults/tests/disk-fail-once/bundle /etc/harmony/bundle
CMD ["/opt/harmony/disk-fail-once", "node"]
