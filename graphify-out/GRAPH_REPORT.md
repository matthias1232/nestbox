# Graph Report - nestbox  (2026-10-25)

## Corpus Check
- 289 files · ~228,153 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 21 file(s) not represented in the graph (top: .example 5, (none) 5, .mmd 4)

## Summary
- 1384 nodes · 2987 edges · 106 communities (52 shown, 54 thin omitted)
- Extraction: 90% EXTRACTED · 10% INFERRED · 0% AMBIGUOUS · INFERRED: 300 edges (avg confidence: 0.94)
- Token cost: 0 input · 0 output

## Community Hubs (Navigation)
- Community 0
- Community 1
- Community 2
- Community 3
- Community 4
- Community 5
- Community 6
- Community 7
- Community 8
- Community 9
- Community 10
- Community 11
- Community 12
- Community 13
- Community 14
- Community 15
- Community 16
- Community 17
- Community 18
- Community 19
- Community 20
- Community 21
- Community 22
- Community 23
- Community 24
- Community 25
- Community 26
- Community 27
- Community 28
- Community 29
- Community 30
- Community 31
- Community 32
- Community 33
- Community 34
- Community 35
- Community 36
- Community 38
- Community 39
- Community 40
- Community 41
- Community 42
- Community 43
- Community 44
- Community 45
- Community 46
- Community 47
- Community 48
- Community 49
- Community 50
- Community 51
- Community 52
- Community 53
- Community 54
- Community 55
- Community 56
- Community 57
- Community 58
- Community 59
- Community 60
- Community 61
- Community 63
- Community 64
- Community 65
- Community 66
- Community 68
- Community 69
- Community 70
- Community 105

## God Nodes (most connected - your core abstractions)
1. `BuildRecipe` - 72 edges
2. `Policy` - 44 edges
3. `Sandbox` - 35 edges
4. `ModuleState` - 28 edges
5. `save_policy()` - 28 edges
6. `NotFound` - 23 edges
7. `render_seed()` - 22 edges
8. `Gateway` - 21 edges
9. `SandboxAdmin` - 21 edges
10. `AdminOnly` - 20 edges

## Surprising Connections (you probably didn't know these)
- `test_preview_endpoint_returns_the_iso_artefacts()` --uses--> `BuildRecipe`  [INFERRED]
  controlplane/tests/test_creator.py → controlplane/apps/builds/models.py
- `test_api_raw_rule_mutation_is_refused()` --uses--> `Policy`  [INFERRED]
  controlplane/tests/test_policy_structured.py → controlplane/apps/policies/models.py
- `test_legacy_imports_are_marked_raw_by_the_data_migration()` --uses--> `Policy`  [INFERRED]
  controlplane/tests/test_policy_structured.py → controlplane/apps/policies/models.py
- `test_policy_nest_section_validates_an_existing_active_policy()` --uses--> `Policy`  [INFERRED]
  controlplane/tests/test_policy_structured.py → controlplane/apps/policies/models.py
- `test_admin_lists_a_policy()` --uses--> `Policy`  [INFERRED]
  controlplane/tests/test_ui.py → controlplane/apps/policies/models.py

## Import Cycles
- None detected.

## Communities (106 total, 54 thin omitted)

### Community 0 - "Community 0"
Cohesion: 0.05
Nodes (33): AdminOnly, role_of(), RolePermission, BackupSnapshotAdmin, BackupTargetAdmin, RestoreJobAdmin, BackupSnapshotSerializer, Meta (+25 more)

### Community 1 - "Community 1"
Cohesion: 0.05
Nodes (15): AgentPackAdmin, dict_get(), NestSection, sections(), validate_spec(), GatewayAdmin, GatewayAdminForm, Meta (+7 more)

### Community 2 - "Community 2"
Cohesion: 0.07
Nodes (16): GatewaySerializer, Meta, GatewayViewSet, WorkspaceMappingSerializer, Meta, WorkspaceMappingViewSet, Gateway, Meta (+8 more)

### Community 3 - "Community 3"
Cohesion: 0.12
Nodes (24): Policy, Meta, apply_policy_to_gateway(), changed_sections(), _check_string_list(), create_policy(), create_policy_from_template(), diff_against_effective() (+16 more)

### Community 4 - "Community 4"
Cohesion: 0.08
Nodes (6): BuildJobAdmin, BuildRecipeAdmin, audit_admin_action(), SandboxAdmin, formfield_for_dbfield(), SandboxTemplateAdmin

### Community 5 - "Community 5"
Cohesion: 0.07
Nodes (14): ContainerAdmin, ServiceAdmin, ContainerSerializer, Meta, Container, Meta, admin(), client_for() (+6 more)

### Community 6 - "Community 6"
Cohesion: 0.08
Nodes (23): FilesystemRuleSerializer, Meta, FilesystemRuleViewSet, LandlockRuleSerializer, Meta, LandlockRuleViewSet, NetworkRuleSerializer, Meta (+15 more)

### Community 7 - "Community 7"
Cohesion: 0.05
Nodes (13): AgentPacksConfig, ApiConfig, BackupsConfig, BuildsConfig, ContainersConfig, IdentityConfig, NetconfigConfig, NetworkConfig (+5 more)

### Community 8 - "Community 8"
Cohesion: 0.07
Nodes (18): Migration, Migration, Migration, Migration, Migration, Migration, Migration, Migration (+10 more)

### Community 9 - "Community 9"
Cohesion: 0.09
Nodes (12): PolicyAdmin, PolicyRevisionAdmin, PolicyTemplateAdmin, build_document(), _document_from_text(), dump_document(), _endpoint_identity(), _mapping() (+4 more)

### Community 10 - "Community 10"
Cohesion: 0.10
Nodes (22): active(), apply_changes(), catalog(), catalog_dict(), desired_keys(), effective_for(), init_state_file(), mark_applied() (+14 more)

### Community 11 - "Community 11"
Cohesion: 0.08
Nodes (18): FilesystemRuleInline, FilesystemRuleInlineForm, Meta, LandlockInline, LandlockInlineForm, Meta, NetworkRuleInline, NetworkRuleInlineForm (+10 more)

### Community 12 - "Community 12"
Cohesion: 0.14
Nodes (20): ModuleState, Meta, pending_restart(), set_enabled(), record_desired(), running(), state_dir(), test_a_contradictory_batch_is_refused_without_a_partial_write() (+12 more)

### Community 13 - "Community 13"
Cohesion: 0.11
Nodes (17): CertificateSerializer, Meta, Certificate, Meta, acme_available(), days_left(), default_certificate_for(), issue_self_signed() (+9 more)

### Community 14 - "Community 14"
Cohesion: 0.11
Nodes (12): _code_for(), exception_handler(), NestboxError, _payload(), LanguageListView, LanguageSerializer, MeSerializer, MeView (+4 more)

### Community 15 - "Community 15"
Cohesion: 0.10
Nodes (19): active_keys(), dependents(), _from_env(), _from_file(), is_active(), _normalise(), _order(), requested_keys() (+11 more)

### Community 16 - "Community 16"
Cohesion: 0.10
Nodes (14): admin(), _client_for(), recipe(), test_download_endpoint_returns_a_zip_with_the_deployment_plan(), test_proxmox_plan_creates_a_vm_with_the_iso(), test_recipe_list_is_available_to_admins(), test_render_endpoint_is_admin_only(), test_render_endpoint_returns_every_deployment_artefact() (+6 more)

### Community 17 - "Community 17"
Cohesion: 0.11
Nodes (8): admin_login_url(), can_access_admin(), install_admin_site(), mfa_is_enabled(), mfa_satisfied(), NestboxAdminSite, role_for_user(), CoreConfig

### Community 18 - "Community 18"
Cohesion: 0.17
Nodes (15): apply(), ApplyPlan, Change, _current_netplan(), _flatten(), jsonable(), plan_change(), render_diff() (+7 more)

### Community 19 - "Community 19"
Cohesion: 0.11
Nodes (3): InMemoryAdapter, OpenShellAdapter, SdkAdapter

### Community 20 - "Community 20"
Cohesion: 0.11
Nodes (19): OperatorOnly, OverlayPeer, Meta, CertificateViewSet, DnsRecordSerializer, Meta, DnsRecordViewSet, NetworkProfileSerializer (+11 more)

### Community 21 - "Community 21"
Cohesion: 0.14
Nodes (13): build_api_urls(), _backup_cards(), _build_cards(), _certificate_cards(), _container_cards(), dashboard_callback(), _sandbox_cards(), is_active() (+5 more)

### Community 22 - "Community 22"
Cohesion: 0.12
Nodes (5): module_category(), module_title(), ModuleStateAdmin, NodeAdmin, OverlayPeerAdmin

### Community 23 - "Community 23"
Cohesion: 0.12
Nodes (10): PolicyTemplateAdminForm, Meta, PolicyTemplateSerializer, Meta, PolicyTemplateViewSet, PolicyViewSet, PolicyTemplate, Meta (+2 more)

### Community 24 - "Community 24"
Cohesion: 0.17
Nodes (12): Command, _port_conflicts(), _ports(), preseed_nests(), recipe_warnings(), render_all(), render_cloud_init(), render_manifest() (+4 more)

### Community 25 - "Community 25"
Cohesion: 0.14
Nodes (19): ProcessRule, admin_user(), api_client(), http_client(), make_structured_policy(), _rule_rows(), test_admin_change_page_renders_unfold_inlines_with_beginner_help(), test_api_exposes_yaml_source_landlock_and_templates() (+11 more)

### Community 26 - "Community 26"
Cohesion: 0.11
Nodes (7): NodeSerializer, Meta, Command, Node, Meta, touch_node(), Profile

### Community 27 - "Community 27"
Cohesion: 0.16
Nodes (12): BuildRecipe, Meta, _crypt_hash(), render_autoinstall(), render_seed(), test_builds_render_only_iso_artefacts(), test_dhcp_recipe_renders_autoinstall(), test_launch_queues_a_job_without_claiming_success() (+4 more)

### Community 28 - "Community 28"
Cohesion: 0.13
Nodes (5): AuditEventAdmin, GroupAdmin, ProfileAdmin, ProfileInline, UserAdmin

### Community 29 - "Community 29"
Cohesion: 0.19
Nodes (10): AgentPack, Meta, Conflict, get_adapter(), create_sandbox(), pack_configuration(), start_sandbox(), stop_sandbox() (+2 more)

### Community 30 - "Community 30"
Cohesion: 0.15
Nodes (8): BuildJobSerializer, Meta, BuildJobViewSet, BuildRecipeSerializer, Meta, BuildRecipeViewSet, BuildJob, Meta

### Community 31 - "Community 31"
Cohesion: 0.15
Nodes (8): ViewerOnly, ServiceInline, NodeViewSet, ServiceSerializer, Meta, ServiceViewSet, Service, Meta

### Community 32 - "Community 32"
Cohesion: 0.14
Nodes (6): SandboxTemplateSerializer, Meta, SandboxTemplateViewSet, Command, SandboxTemplate, Meta

### Community 33 - "Community 33"
Cohesion: 0.18
Nodes (7): decrypt(), encrypt(), _fernet(), recipe(), test_autoinstall_never_contains_the_plaintext_password(), test_password_is_encrypted_at_rest(), test_preview_endpoint_returns_the_iso_artefacts()

### Community 34 - "Community 34"
Cohesion: 0.20
Nodes (10): render_chrony(), _env_block(), render_brev_command(), render_brev_setup(), render_install_script(), render_provisioning(), render_proxmox_plan(), test_brev_script_is_user_facing_and_uses_sudo() (+2 more)

### Community 35 - "Community 35"
Cohesion: 0.23
Nodes (4): NotFound, RuntimeUnavailable, DockerRuntime, _parse_ts()

### Community 36 - "Community 36"
Cohesion: 0.23
Nodes (8): Sandbox, Meta, _recipe(), test_sandbox_url_carries_the_port(), test_seed_nests_creates_a_row_with_its_port(), test_seed_nests_is_idempotent_and_follows_a_changed_port(), test_seed_nests_skips_a_nameless_entry(), test_seed_nests_without_a_recipe_writes_nothing()

### Community 38 - "Community 38"
Cohesion: 0.19
Nodes (5): annotate_operations(), _camel(), fix_operation_ids(), main(), stats()

### Community 39 - "Community 39"
Cohesion: 0.22
Nodes (5): available(), container_id(), _request(), restart_self(), _restart()

### Community 41 - "Community 41"
Cohesion: 0.33
Nodes (4): audit(), SandboxSerializer, Meta, SandboxViewSet

### Community 42 - "Community 42"
Cohesion: 0.20
Nodes (3): ProvisioningRecipeSerializer, Meta, ProvisioningRecipeViewSet

### Community 43 - "Community 43"
Cohesion: 0.20
Nodes (3): _as_bool(), Command, ModuleError

### Community 44 - "Community 44"
Cohesion: 0.38
Nodes (3): PolicySerializer, Meta, apply_structured_payload()

### Community 45 - "Community 45"
Cohesion: 0.22
Nodes (3): preset_document(), presets(), builtin_presets()

### Community 47 - "Community 47"
Cohesion: 0.22
Nodes (3): BuildJobInline, BuildRecipeAdminForm, Meta

### Community 49 - "Community 49"
Cohesion: 0.39
Nodes (4): CertificateAdmin, DnsRecordAdmin, NetworkProfileAdmin, ProxyRouteAdmin

### Community 50 - "Community 50"
Cohesion: 0.25
Nodes (4): _manage(), test_core_only_app_registry_and_database_checks_pass(), test_core_only_check_boots_without_containers(), test_core_only_migrate_then_enabling_containers_keeps_rows()

### Community 54 - "Community 54"
Cohesion: 0.29
Nodes (3): policy(), test_create_persists_assigned_policy(), test_start_requires_and_applies_policy()

### Community 55 - "Community 55"
Cohesion: 0.33
Nodes (3): AgentPackSerializer, Meta, AgentPackViewSet

### Community 57 - "Community 57"
Cohesion: 0.33
Nodes (3): Migration, preserve_legacy_documents(), seed_builtin_templates()

### Community 59 - "Community 59"
Cohesion: 0.60
Nodes (4): DEBIAN_FRONTEND, json(), retry(), firstboot.sh script

### Community 63 - "Community 63"
Cohesion: 0.50
Nodes (3): NESTBOX_CONFIG_DIR, NESTBOX_INSTALL_DIR, brev.sh script

## Knowledge Gaps
- **5 isolated node(s):** `DEBIAN_FRONTEND`, `nestbox`, `NESTBOX_INSTALL_DIR`, `NESTBOX_CONFIG_DIR`, `DEBIAN_FRONTEND`
  These have ≤1 connection - possible missing edges. (Counts symbols only; 513 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **54 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `BuildRecipe` connect `Community 27` to `Community 33`, `Community 34`, `Community 4`, `Community 42`, `Community 47`, `Community 16`, `Community 24`, `Community 26`, `Community 30`?**
  _High betweenness centrality (0.066) - this node is a cross-community bridge._
- **Are the 51 inferred relationships involving `BuildRecipe` (e.g. with `BuildRecipeAdmin` and `BuildRecipeAdminForm`) actually correct?**
  _`BuildRecipe` has 51 INFERRED edges - model-reasoned connections that need verification._
- **What connects `DEBIAN_FRONTEND`, `nestbox`, `NESTBOX_INSTALL_DIR` to the rest of the system?**
  _5 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Community 0` be split into smaller, more focused modules?**
  _Cohesion score 0.05454545454545454 - nodes in this community are weakly interconnected._
- **Why does `NotFound` connect `Community 35` to `Community 1`, `Community 4`, `Community 5`, `Community 6`, `Community 14`, `Community 51`, `Community 23`, `Community 29`, `Community 30`, `Community 31`?**
  _High betweenness centrality (0.057) - this node is a cross-community bridge._
- **Are the 30 inferred relationships involving `Policy` (e.g. with `Command` and `PolicyAdmin`) actually correct?**
  _`Policy` has 30 INFERRED edges - model-reasoned connections that need verification._
- **Should `Community 1` be split into smaller, more focused modules?**
  _Cohesion score 0.05450733752620545 - nodes in this community are weakly interconnected._