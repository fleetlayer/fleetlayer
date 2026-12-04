---
title: The Fleetlayer iPhone app is on the App Store
description: Fleetlayer's iPhone app is free on the App Store. It shows every agent on every machine, lets you answer them while you're away from your desk, and approves their requests with Face ID.
date: 2026-12-04
author: Nathan Broadbent
draft: false
---

Fleetlayer's iPhone app is now on the [App Store](https://apps.apple.com/app/fleetlayer/id6841242922), and it's free. Until today you could only get it through the TestFlight beta.

If you run agents on more than one machine, you've probably left your desk and wondered whether one of them has been waiting on a question for the last twenty minutes. The app is for that moment. It shows every session on every machine in your fleet, grouped by machine, with the ones waiting on you at the top. When you run dozens, you can search and filter them.

![The session list: one session needs you, four are working and two have finished, grouped by machine.](sessions.webp)

## Read what happened, then answer

Open a session to see what the agent did. The conversation reads like a chat, with each tool call folded into one line, so you can open the ones you care about. From there you can answer a question or a permission prompt, send a message or a photo, or stop an agent that's gone the wrong way.

## Approve requests with Face ID

Some things an agent shouldn't do without your yes, like a deploy or reading a production password. When one of your agents asks for something like that, the request appears in the Approvals tab with who's asking and why. Face ID approves exactly the request you see, so you don't have to walk back to your laptop.

![An approval request in the app, waiting for Face ID.](approval.webp)

## Built for a patchy connection

Phones lose signal. A message you send while an agent is busy waits its turn, and until it's delivered you can still edit it, send it now or withdraw it. The app opens where you left it, in the session you were reading.

The Machines tab shows which of your machines are online, and the Usage tab shows how much of each Claude account you've used.

## Setting it up

The app connects to your own Fleetlayer, running on your own machines. If you haven't set Fleetlayer up yet, [start on your laptop](/docs/guides/laptop/) first. Then sign in to the app with a passkey, and Face ID keeps it locked.

Notifications and an Android app are coming next. More about the app is on [its page](/phone/).
