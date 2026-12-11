CLUSTER ?= otelcol-rs
KUBECTL ?= kubectl --context kind-$(CLUSTER)
IMAGE   ?= otelcol-rs:dev

.PHONY: bench deploy-sink compare deploy-go deploy-rs build test kind-up kind-down image kind-load deploy-monitoring deploy-smoke dashboards grafana prom

build:
	cargo build --release
test:
	cargo test --workspace
kind-up:
	kind create cluster --name $(CLUSTER) --config deploy/kind/cluster.yaml
kind-down:
	kind delete cluster --name $(CLUSTER)
image:
	docker build -t $(IMAGE) .
kind-load: image
	kind load docker-image $(IMAGE) --name $(CLUSTER)
dashboards:
	$(KUBECTL) create namespace monitoring --dry-run=client -o yaml | $(KUBECTL) apply -f -
	$(KUBECTL) -n monitoring create configmap grafana-dashboards --from-file=deploy/monitoring/dashboards --dry-run=client -o yaml | $(KUBECTL) apply -f -
deploy-monitoring: dashboards
	$(KUBECTL) apply -f deploy/monitoring/namespace.yaml
	$(KUBECTL) apply -f deploy/monitoring/prometheus.yaml -f deploy/monitoring/grafana.yaml -f deploy/monitoring/monitor-collector.yaml
deploy-smoke: kind-load
	$(KUBECTL) apply -f deploy/rust/smoke.yaml
grafana:
	$(KUBECTL) -n monitoring port-forward svc/grafana 3000:3000
prom:
	$(KUBECTL) -n monitoring port-forward svc/prometheus 9090:9090
compare:
	tools/capture.sh $(OUT) $(SINCE)
	cargo run -q -p otelcol-compare -- $(OUT)/go-cluster.jsonl $(OUT)/rs-cluster.jsonl
	cargo run -q -p otelcol-compare -- $(OUT)/go-agent.jsonl $(OUT)/rs-agent.jsonl
deploy-go:
	$(KUBECTL) apply -f deploy/go/otelcol-go.yaml
deploy-rs: kind-load
	$(KUBECTL) apply -f deploy/rust/kubeletstats-daemonset.yaml -f deploy/rust/k8scluster-deployment.yaml
bench:
	tools/bench.sh results/$(RUN) $(WARMUP) $(MEASURE)
deploy-sink:
	$(KUBECTL) apply -f deploy/bench/sink.yaml
