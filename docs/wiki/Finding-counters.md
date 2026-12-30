# Finding counters

Windows has thousands of counters. There are three ways to find one.

## Search: `Ctrl+K`

Type roughly what you want. The words can be misspelled and in any order, and descriptions are searched too.

| You type | You get |
|---|---|
| `procesor tme` | `\Processor(_Total)\% Processor Time` |
| `dsk queu lenght` | `\PhysicalDisk(_Total)\Avg. Disk Queue Length` |

![Search results for dsk queu lenght](../images/search.png)

`Enter` adds the selected counter. `Shift+Enter` adds it for every instance, such as each disk. `Esc` closes the search.

## Browse: **Add counters**

1. Type in the filter, or open an object such as *Memory* to see its counters.
2. For an object with several instances, choose them under **Instances**. `_Total` is the sum or average of all of them.
3. Choose **Add to list ►**, and repeat for others.
4. Turn on **Show description** to read what a counter measures.
5. Add the list to the graph.

## List: the command line

```powershell
perfmon-rs --list "disk queue"
```

```text
\LogicalDisk(*)\Avg. Disk Queue Length
\LogicalDisk(*)\Avg. Disk Read Queue Length
\LogicalDisk(*)\Avg. Disk Write Queue Length
\LogicalDisk(*)\Current Disk Queue Length
\PhysicalDisk(*)\Avg. Disk Queue Length
...
```

This matches whole text and does not correct typos.

## Counter paths

A path is `\Object(Instance)\Counter`, or `\Object\Counter` when there are no instances.

| Path | Meaning |
|---|---|
| `\Memory\Available MBytes` | One value for the computer |
| `\Processor(0)\% Processor Time` | The first processor |
| `\Process(chrome*)\Working Set` | Every process whose name starts with chrome |
| `\Network Interface(*)\Bytes Total/sec` | Every network adapter, including ones that appear later |

A wildcard adds at most 64 series. Names are in English on every Windows language.

## Useful counters

| Question | Counter | Look for |
|---|---|---|
| Is the processor busy? | `\Processor(_Total)\% Processor Time` | Long periods near 100 |
| Are programs waiting for it? | `\System\Processor Queue Length` | Staying well above the number of processors |
| Is memory short? | `\Memory\Available MBytes` | Falling towards zero |
| Is the disk slow? | `\PhysicalDisk(_Total)\Avg. Disk sec/Read` | Above about 0.02, which is 20 ms |
| Is the network busy? | `\Network Interface(*)\Bytes Total/sec` | Close to the speed of the link |

The last column is a rule of thumb. What is normal for your computer is a better guide.
