from django.conf import settings
from django.db import migrations, models
import django.db.models.deletion


class Migration(migrations.Migration):
    dependencies = [("core", "0008_nodecommand"), migrations.swappable_dependency(settings.AUTH_USER_MODEL)]

    operations = [
        migrations.AlterField(model_name="nodecommand", name="kind", field=models.CharField(choices=[("health_probe", "health_probe"), ("hardware_probe", "hardware_probe"), ("runtime_sync", "runtime_sync"), ("model_install", "model_install"), ("model_start", "model_start"), ("model_stop", "model_stop"), ("model_apply_config", "model_apply_config"), ("model_probe", "model_probe"), ("model_metrics", "model_metrics"), ("model_logs", "model_logs"), ("cuda_install", "cuda_install"), ("cuda_remove", "cuda_remove")], max_length=30)),
        migrations.CreateModel(name="ModelDeployment", fields=[
            ("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")), ("name", models.SlugField(max_length=100, unique=True)),
            ("runtime", models.CharField(choices=[("vllm", "vLLM"), ("sglang", "SGLang"), ("tensorrt_llm", "TensorRT-LLM"), ("nim", "NVIDIA NIM"), ("triton", "NVIDIA Triton")], default="vllm", max_length=30)),
            ("image", models.CharField(blank=True, max_length=500)), ("model_ref", models.CharField(max_length=500)), ("revision", models.CharField(blank=True, max_length=160)),
            ("state", models.CharField(choices=[("draft", "draft"), ("installing", "installing"), ("installed", "installed"), ("installed_but_unschedulable", "installed_but_unschedulable"), ("starting", "starting"), ("running", "running"), ("stopped", "stopped"), ("degraded", "degraded"), ("failed", "failed")], default="draft", max_length=40)),
            ("force_install", models.BooleanField(default=False)), ("resource_assessment", models.JSONField(blank=True, default=dict)), ("configuration", models.JSONField(blank=True, default=dict)),
            ("reserved_vram_mb", models.PositiveIntegerField(default=0)), ("reserved_memory_mb", models.PositiveIntegerField(default=0)), ("reserved_cpu", models.DecimalField(decimal_places=2, default=0, max_digits=6)),
            ("last_error", models.CharField(blank=True, max_length=500)), ("created_at", models.DateTimeField(auto_now_add=True)), ("updated_at", models.DateTimeField(auto_now=True)),
            ("catalog_entry", models.ForeignKey(blank=True, null=True, on_delete=django.db.models.deletion.SET_NULL, related_name="deployments", to="core.modelcatalogentry")),
            ("created_by", models.ForeignKey(null=True, on_delete=django.db.models.deletion.SET_NULL, to=settings.AUTH_USER_MODEL, related_name="+")),
            ("endpoint", models.OneToOneField(blank=True, null=True, on_delete=django.db.models.deletion.SET_NULL, related_name="deployment", to="core.modelendpoint")),
            ("node", models.ForeignKey(on_delete=django.db.models.deletion.PROTECT, related_name="model_deployments", to="core.node")),
        ], options={"ordering": ["name"]}),
        migrations.AddIndex(model_name="modeldeployment", index=models.Index(fields=["node", "state"], name="core_modeld_node_id_c26950_idx")),
        migrations.AddIndex(model_name="modeldeployment", index=models.Index(fields=["runtime", "state"], name="core_modeld_runtime_78d0c3_idx")),
        migrations.CreateModel(name="ModelConfigurationRevision", fields=[
            ("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")), ("revision", models.PositiveIntegerField()), ("configuration", models.JSONField(default=dict)), ("resource_assessment", models.JSONField(blank=True, default=dict)), ("note", models.CharField(blank=True, max_length=300)), ("created_at", models.DateTimeField(auto_now_add=True)),
            ("created_by", models.ForeignKey(null=True, on_delete=django.db.models.deletion.SET_NULL, to=settings.AUTH_USER_MODEL, related_name="+")), ("deployment", models.ForeignKey(on_delete=django.db.models.deletion.CASCADE, related_name="revisions", to="core.modeldeployment")),
        ], options={"ordering": ["-revision"]}),
        migrations.AddConstraint(model_name="modelconfigurationrevision", constraint=models.UniqueConstraint(fields=("deployment", "revision"), name="uniq_model_deployment_revision")),
        migrations.CreateModel(name="ModelMetricSample", fields=[
            ("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")), ("client_id", models.CharField(blank=True, max_length=160)), ("metrics", models.JSONField(default=dict)), ("occurred_at", models.DateTimeField(db_index=True)), ("created_at", models.DateTimeField(auto_now_add=True)),
            ("deployment", models.ForeignKey(on_delete=django.db.models.deletion.CASCADE, related_name="metric_samples", to="core.modeldeployment")), ("sandbox_name", models.CharField(blank=True, db_index=True, max_length=100)),
        ], options={"ordering": ["-occurred_at", "-id"]}),
        migrations.AddIndex(model_name="modelmetricsample", index=models.Index(fields=["deployment", "-occurred_at"], name="core_modelm_deploym_b8bb77_idx")), migrations.AddIndex(model_name="modelmetricsample", index=models.Index(fields=["sandbox_name", "-occurred_at"], name="core_modelm_sandbox_1a9625_idx")),
        migrations.CreateModel(name="ModelLogEntry", fields=[
            ("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")), ("level", models.CharField(default="info", max_length=12)), ("source", models.CharField(default="runtime", max_length=40)), ("message", models.TextField()), ("occurred_at", models.DateTimeField(db_index=True)), ("created_at", models.DateTimeField(auto_now_add=True)),
            ("deployment", models.ForeignKey(on_delete=django.db.models.deletion.CASCADE, related_name="log_entries", to="core.modeldeployment")),
        ], options={"ordering": ["-occurred_at", "-id"]}),
        migrations.AddIndex(model_name="modellogentry", index=models.Index(fields=["deployment", "level", "-occurred_at"], name="core_modell_deploym_cf679a_idx")),
    ]
