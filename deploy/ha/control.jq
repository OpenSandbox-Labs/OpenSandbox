# URL 及对象存储凭据只从原配置 Secret 挂载，避免将密钥写进部署清单。
.items |= map(
  if .kind=="Deployment" then
    .spec.template.spec.containers[0].env += [
      {name:"OPENSANDBOX_ARTIFACT_ENDPOINT",value:$endpoint},
      {name:"OPENSANDBOX_ARTIFACT_BUCKET",value:$bucket}]
  else . end)
| if $canary then
  # 独立标签避免进入正式 Service，单独放行灰度 API 到 Worker。
  .items |= map(
    if .metadata.name=="opensandbox-api" and (.kind=="Deployment" or .kind=="Service") then
      .metadata.name="opensandbox-canary" |
      if .kind=="Deployment" then
        .spec.replicas=1 | .spec.selector.matchLabels.app="opensandbox-canary" |
        .spec.template.metadata.labels.app="opensandbox-canary" |
        del(.spec.template.spec.affinity)
      else .spec.selector.app="opensandbox-canary" end
    elif .kind=="NetworkPolicy" and .metadata.name=="opensandbox-worker" then
      .metadata.name="opensandbox-canary" |
      .spec.ingress[0].from=[{podSelector:{matchLabels:{app:"opensandbox-canary"}}}]
    else empty end)
else . end
