import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;

class CheckSandbox {
    public static void main(String[] args) throws Exception {
        String id = System.getenv("SANDBOX_ID");
        if (id == null || !id.matches("[A-Za-z0-9_-]+")) {
            throw new IllegalArgumentException("Set SANDBOX_ID");
        }
        URI gateway = URI.create(System.getenv("OPENSANDBOX_URL"));
        var request = HttpRequest.newBuilder(gateway.resolve("/sandboxes/" + id))
            .timeout(Duration.ofSeconds(15))
            .header("X-API-Key", System.getenv("E2B_API_KEY"))
            .GET().build();
        var client = HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();
        var response = client.send(request, HttpResponse.BodyHandlers.discarding());
        if (response.statusCode() != 200) {
            throw new IllegalStateException("HTTP " + response.statusCode());
        }
        System.out.println("Sandbox found: " + id);
    }
}
