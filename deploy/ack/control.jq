# 将发布物、运行密钥、节点工作盘分开挂载。API 所有挂载只读且不包含 Worker 工作盘。
def meta($name): {name:$name,namespace:$ns,labels:{"app.kubernetes.io/managed-by":"opensandbox"}};
def resource($kind;$name): {apiVersion:"v1",kind:$kind,metadata:meta($name)};
def labelsFor($role): {app:("opensandbox-"+$role)};
def service($role;$port):
  resource("Service";"opensandbox-"+$role) + {spec:{selector:labelsFor($role),ports:[{name:"http",port:$port}]}};
def source($part;$path): {name:"images",readOnly:true,subPath:$part,mountPath:$path};
def basefile($path): source("base/"+$base+$path;$path);
def cachefile($name): basefile("/opensandbox/.cache/"+$name);
def static_mounts:
  [basefile("/lib/x86_64-linux-gnu"),basefile("/lib64"),
   (["timeout","mount","umount","tar"][] | basefile("/usr/bin/"+.)),
   (["image","images","runsc"][] | cachefile(.)),
   (if $desktop then cachefile("desktop") else empty end),
   source("runner/"+$runner+"/opensandbox/opensandbox";"/opensandbox/opensandbox"),
   source("control/"+$control+"/opensandbox/web";"/opensandbox/web"),
   source("control/"+$control+"/opensandbox/kubectl";"/usr/bin/kubectl"),
   source("control/"+$control+"/opensandbox/ca-certificates.crt";"/etc/ssl/certs/ca-certificates.crt"),
   {name:"config",readOnly:true,mountPath:"/etc/opensandbox"},
   {name:"kube",readOnly:true,mountPath:"/etc/opensandbox-kube"},
   {name:"releases",readOnly:true,mountPath:"/opensandbox/.cache/ack/releases"}];
def envs($api):
  ({HOME:"/tmp", KUBECONFIG:"/etc/opensandbox-kube/access", OPENSANDBOX_EXECUTOR:"kubernetes", OPENSANDBOX_NAMESPACE:$schema,
    OPENSANDBOX_CONFIG_DIR:"/etc/opensandbox", OPENSANDBOX_K8S_NAMESPACE:$ns, OPENSANDBOX_KUBECTL:"/usr/bin/kubectl",
    OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:$image, OPENSANDBOX_K8S_IMAGE_PVC:"opensandbox-images",
    OPENSANDBOX_K8S_CONTROLLER:$controller, OPENSANDBOX_REGION:$region,
    OPENSANDBOX_PORT:"18789", OPENSANDBOX_WORKER_PORT:"18790", OPENSANDBOX_TLS_PORT:"0",
    OPENSANDBOX_WORKER_ROUTES:({"node-local":"opensandbox-worker"}|tojson)} +
   (if $api then {OPENSANDBOX_STATELESS_API:"1",OPENSANDBOX_API_BIND:"0.0.0.0"}
    else {OPENSANDBOX_STATE:"/var/lib/opensandbox/state",OPENSANDBOX_WORKER_BIND:"0.0.0.0"} end))
    | to_entries | map({name:.key,value:.value});
def deployment($role):
  ($role=="api") as $api |
  {apiVersion:"apps/v1",kind:"Deployment",metadata:meta("opensandbox-"+$role),spec:{
    replicas:(if $api then $replicas else 1 end),
    strategy:(if $api then {type:"RollingUpdate",rollingUpdate:{maxUnavailable:1,maxSurge:0}}
              else {type:"Recreate"} end),
    selector:{matchLabels:labelsFor($role)},
    template:{metadata:{labels:labelsFor($role),annotations:{"opensandbox.io/config":$revision}},
    spec:({nodeSelector:{"kubernetes.io/arch":"amd64","opensandbox.io/runtime":"gvisor"},
      tolerations:[{key:"opensandbox.io/runtime",operator:"Equal",value:"gvisor",effect:"NoSchedule"}],
      serviceAccountName:(if $api then "opensandbox-observer" else "opensandbox-controller" end),
      automountServiceAccountToken:true, enableServiceLinks:false, terminationGracePeriodSeconds:(if $api then 20 else 120 end),
      volumes:([{name:"images",persistentVolumeClaim:{claimName:"opensandbox-images",readOnly:true}},
        {name:"releases",configMap:{name:"opensandbox-releases"}},
        {name:"kube",configMap:{name:"opensandbox-kube"}},
        {name:"config",secret:{secretName:(if $api then $apiSecret else "opensandbox-config" end),defaultMode:256}}] +
        (if $api then [] else [{name:"data",persistentVolumeClaim:{claimName:"opensandbox-worker-data"}},
                               {name:"tmp",emptyDir:{sizeLimit:"1Gi"}}] end)),
      containers:[{
        name:$role,image:$image,imagePullPolicy:"IfNotPresent",workingDir:"/opensandbox",env:envs($api),
        command:(if $api then ["/opensandbox/opensandbox","serve"] else
          ["/bin/sh","-ec","umask 077; mkdir -p /var/lib/opensandbox/state; chmod 700 /var/lib/opensandbox/state; exec /opensandbox/opensandbox worker"] end),
        securityContext:(if $api then {capabilities:{drop:["ALL"]},readOnlyRootFilesystem:true,
          allowPrivilegeEscalation:false,seccompProfile:{type:"RuntimeDefault"}}
          else {capabilities:{add:["SYS_ADMIN"]}} end),
        volumeMounts:(static_mounts + (if $api then [] else
          [{name:"data",mountPath:"/var/lib/opensandbox"},{name:"tmp",mountPath:"/tmp"}] end)),
        resources:(if $api then {requests:{cpu:"100m",memory:"128Mi"},limits:{cpu:"1",memory:"768Mi"}}
                   else {requests:{cpu:"250m",memory:"512Mi"},limits:{cpu:"2",memory:"2Gi"}} end),
        readinessProbe:({periodSeconds:3,timeoutSeconds:2,failureThreshold:3} +
         (if $api then {httpGet:{port:18789,path:"/readyz"}} else {tcpSocket:{port:18790}} end))
      }]} +
      (if $api then {affinity:{podAntiAffinity:{requiredDuringSchedulingIgnoredDuringExecution:[
        {labelSelector:{matchLabels:labelsFor($role)},topologyKey:"kubernetes.io/hostname"}]}}} else {} end))
  }}};
# 仅 Worker 能创建执行 Pod。API 运维水位只读节点、资源用量与本命名空间事件。
def observer:
  "opensandbox-observer" as $id |
  (resource("ServiceAccount";$id)+{automountServiceAccountToken:false}),
  {apiVersion:"rbac.authorization.k8s.io/v1",kind:"Role",metadata:meta($id),rules:[
    {apiGroups:[""],resources:["pods","events","persistentvolumeclaims"],verbs:["get","list"]},
    {apiGroups:["metrics.k8s.io"],resources:["pods"],verbs:["get","list"]}]},
  (["Role","ClusterRole"][] as $kind | ($kind=="Role") as $local |
   {apiVersion:"rbac.authorization.k8s.io/v1",kind:($kind+"Binding"),
    metadata:(if $local then meta($id) else (meta($ns+"-"+$id)|del(.namespace)) end),
    roleRef:{kind:$kind,name:(if $local then $id else $ns+"-opensandbox-controller" end),apiGroup:"rbac.authorization.k8s.io"},
    subjects:[{kind:"ServiceAccount",name:$id,namespace:$ns}]});
def access:
  "/var/run/secrets/kubernetes.io/serviceaccount/" as $dir |
  resource("ConfigMap";"opensandbox-kube")+{data:{access:({
    apiVersion:"v1",kind:"Config","current-context":"opensandbox",
    clusters:[{name:"cluster",cluster:{server:"https://kubernetes.default.svc","certificate-authority":($dir+"ca.crt")}}],
    users:[{name:"pod",user:{tokenFile:($dir+"token")}}],
    contexts:[{name:"opensandbox",context:{cluster:"cluster",user:"pod",namespace:$ns}}]}|tojson)}};
def ingress($role;$from;$ports):
  {apiVersion:"networking.k8s.io/v1",kind:"NetworkPolicy",metadata:meta("opensandbox-"+$role),
   spec:{podSelector:{matchLabels:labelsFor($role)},policyTypes:["Ingress"],ingress:[{
     from:($from|map({podSelector:{matchLabels:labelsFor(.)}})),ports:($ports|map({protocol:"TCP",port:.}))}]}};
{apiVersion:"v1",kind:"List",items:[observer,access,service("worker";18790),service("api";18789),
 ingress("worker";["api","worker"];[18790]),deployment("worker"),deployment("api"),
 {apiVersion:"policy/v1",kind:"PodDisruptionBudget",metadata:meta("opensandbox-api"),
  spec:{maxUnavailable:1,selector:{matchLabels:labelsFor("api")}}}]}
