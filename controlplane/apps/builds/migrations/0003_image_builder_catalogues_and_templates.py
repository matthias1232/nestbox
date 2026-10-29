# Generated manually for the image-builder catalogue and reusable capability templates.
from django.db import migrations, models
import django.db.models.deletion


class Migration(migrations.Migration):
    dependencies = [("builds", "0002_remove_buildrecipe_proxy_remove_buildrecipe_tls_and_more")]

    operations = [
        migrations.CreateModel(
            name="BuildTemplate",
            fields=[
                ("id", models.BigAutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")),
                ("name", models.CharField(max_length=120, unique=True)),
                ("description", models.TextField(blank=True)),
                ("distribution", models.CharField(choices=[("ubuntu", "Ubuntu (APT)"), ("debian", "Debian (APT)"), ("fedora", "Fedora (DNF)"), ("rhel", "RHEL-compatible (DNF)"), ("alpine", "Alpine Linux (APK)")], default="ubuntu", max_length=20)),
                ("repositories", models.JSONField(blank=True, default=list)),
                ("post_install_packages", models.JSONField(blank=True, default=list)),
                ("mcp_servers", models.JSONField(blank=True, default=list)),
                ("agent_tools", models.JSONField(blank=True, default=list)),
                ("is_default", models.BooleanField(default=False)),
                ("is_shared", models.BooleanField(default=True)),
                ("created_at", models.DateTimeField(auto_now_add=True)),
                ("updated_at", models.DateTimeField(auto_now=True)),
            ],
            options={"ordering": ["name"]},
        ),
        migrations.AddField(model_name="buildrecipe", name="distribution", field=models.CharField(choices=[("ubuntu", "Ubuntu (APT)"), ("debian", "Debian (APT)"), ("fedora", "Fedora (DNF)"), ("rhel", "RHEL-compatible (DNF)"), ("alpine", "Alpine Linux (APK)")], default="ubuntu", max_length=20)),
        migrations.AddField(model_name="buildrecipe", name="distribution_release", field=models.CharField(blank=True, max_length=80)),
        migrations.AddField(model_name="buildrecipe", name="repositories", field=models.JSONField(blank=True, default=list, help_text="Repository definitions: name, url, suite/components (APT), key, enabled.")),
        migrations.AddField(model_name="buildrecipe", name="post_install_packages", field=models.JSONField(blank=True, default=list, help_text="Packages installed after repositories and keys are registered at first boot.")),
        migrations.AddField(model_name="buildrecipe", name="mcp_servers", field=models.JSONField(blank=True, default=list, help_text="MCP assignments supplied to preseeded agents, including name, transport and URL/command.")),
        migrations.AddField(model_name="buildrecipe", name="agent_tools", field=models.JSONField(blank=True, default=list, help_text="Additional agent tools and their configuration provisioned into the image.")),
        migrations.AddField(model_name="buildrecipe", name="template", field=models.ForeignKey(blank=True, null=True, on_delete=django.db.models.deletion.SET_NULL, related_name="recipes", to="builds.buildtemplate")),
    ]
