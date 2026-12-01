package com.limelight.rhremote;

import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.annotation.Config;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import static org.junit.Assert.*;

@RunWith(RobolectricTestRunner.class)
@Config(sdk=28)
public class RhRouteRaceTest {
    private static void receive(Socket connection) throws Exception {
        connection.setSoTimeout(3000);
        BufferedReader input=new BufferedReader(new InputStreamReader(connection.getInputStream(),StandardCharsets.US_ASCII));
        String line=input.readLine();
        assertTrue(line.startsWith("GET /serverinfo?"));
        while((line=input.readLine())!=null&&!line.isEmpty()){}
    }
    private static void reply(Socket connection) throws Exception {
        String body="<root><uniqueid>paired-id</uniqueid></root>";
        String response="HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: "+body.length()+"\r\n\r\n"+body;
        connection.getOutputStream().write(response.getBytes(StandardCharsets.US_ASCII));
        connection.getOutputStream().flush();
    }
    @Test public void stalledFirstRouteDoesNotBlockNextAndPreferredReplyWinsGracePeriod()throws Exception {
        for(boolean preferredReady:new boolean[]{true,false}){
            try(ServerSocket server=new ServerSocket(0,4,InetAddress.getByName("127.0.0.1"))){
                server.setSoTimeout(3000);
                FutureTask<Void> responder=new FutureTask<>(()->{
                    try(Socket first=server.accept()){
                        receive(first);
                        try(Socket later=server.accept()){
                            receive(later);reply(later);
                            if(preferredReady)reply(first);
                            else Thread.sleep(350);
                        }
                    }
                    return null;
                });
                Thread thread=new Thread(responder);thread.setDaemon(true);thread.start();
                List<List<RhNetwork.DirectAddress>> groups=Arrays.asList(
                    Collections.singletonList(new RhNetwork.DirectAddress("lan","127.0.0.1")),
                    Collections.singletonList(new RhNetwork.DirectAddress("public_direct","127.0.0.1")));
                JSONArray attempts=new JSONArray();
                JSONObject hit=RhNetwork.raceDirect(groups,"paired-id",server.getLocalPort(),null,null,attempts);
                assertNotNull(hit);
                assertEquals(preferredReady?"lan":"public_direct",hit.getString("route"));
                responder.get(4,TimeUnit.SECONDS);
            }
        }
    }
}
